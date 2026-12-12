use super::*;
pub(super) struct Projection<'a> {
    pub(super) input: ModelRequest<'a>,
    pub(super) allowed_actions: Option<Vec<&'static str>>,
    pub(super) verification_edit: Option<VerificationActions>,
    pub(super) tool_recovery_batch: Option<String>,
    pub(super) preserves_prefix: bool,
    pub(super) first_action: Option<FirstAction>,
}
impl Projection<'_> {
    pub(super) fn visible_source(&self, mode: Mode<'_>) -> SourceCoverage {
        let first_action = self.first_action;
        let input = &self.input;
        let cli_contract = matches!(mode, RequestMode::CliContract(_));
        let source_view = input.items.iter().find_map(|item| match item {
            PromptItem::SourceView(view) | PromptItem::ExactEditSource { view, .. } => Some(view),
            _ => None,
        });
        if (matches!(first_action, Some(FirstAction::InspectVisible))
            || matches!(
                mode,
                RequestMode::VerificationRepair {
                    edit_ready: false,
                    ..
                }
            ))
            && let Some(view) = source_view
        {
            return view.coverage();
        }
        if cli_contract
            && let Some(facts) = input.items.iter().find_map(|item| match item {
                PromptItem::TaskProjection(facts) => Some(facts),
                _ => None,
            })
        {
            return cli_source_coverage(facts);
        }
        SourceCoverage::default()
    }
}
impl Candidate<'_> {
    fn verification(
        &self,
        context: &Context<'_>,
        verification_edits: Option<VerificationEdits>,
    ) -> Result<Option<VerificationActions>, Stop> {
        let mode = self.mode;
        let review_source = &self.review_source;
        let offer_support_read = self.offer_support_read;
        let support_paths = &self.catalog.support_paths;
        let verification_edit_ready = matches!(
            mode,
            RequestMode::VerificationRepair {
                edit_ready: true,
                ..
            } | RequestMode::ReviewRepair(_)
        );
        let verification_edit = if verification_edit_ready {
            Some(VerificationActions {
                bind_file_versions: (self.catalog.versioned
                    && context.profile == ProfileId::BaselineV1)
                    || (matches!(mode, RequestMode::ReviewRepair(_))
                        && !context.profile.uses_version_id()),
                edits: if matches!(mode, RequestMode::ReviewRepair(_)) {
                    review_source.as_ref().map(SourceView::verification_edits)
                } else {
                    verification_edits
                }
                .ok_or_else(|| {
                    (
                        RunOutcome::Failed,
                        "The prepared edit has no source view.".to_owned(),
                    )
                })?,
                read_paths: if offer_support_read {
                    support_paths.clone()
                } else {
                    Vec::new()
                },
            })
        } else {
            None
        };

        Ok(verification_edit)
    }

    fn allowed<'s>(
        &'s self,
        context: &'s Context<'_>,
        input: &mut ModelRequest<'s>,
    ) -> Option<Vec<&'static str>> {
        let adaptive = self.policy.adaptive;
        let mode = self.mode;
        if adaptive {
            // The adaptive catalog is fixed by the runtime. A projected source
            // block or a provider tool_choice cannot confer an action.
            if matches!(mode, RequestMode::Full { .. }) {
                input.tools = context.tools;
            }
            Some(workflow::action_names(input.tools, input.allow_tools))
        } else if context.profile.uses_engineering_workflow() {
            context.retain_engineering_instructions(input);
            if context.profile == ProfileId::BaselineV2
                && matches!(mode, RequestMode::Full { .. })
                && input.allow_tools
            {
                context.append_first_edit_focus(input);
            }
            Some(workflow::assemble_tools(input))
        } else {
            None
        }
    }
    fn window_request<'s>(&'s self, context: &'s Context<'_>, cut: usize) -> ModelRequest<'s> {
        let native_from = if self.through == self.policy.limits.checkpoint_through {
            self.native_boundary
        } else {
            context.history.len()
        };
        context.window_request(
            self.policy.scope,
            self.output_tokens,
            cut,
            native_from,
            self.checkpoint_source_bytes,
        )
    }

    fn full<'s>(&'s self, context: &'s Context<'_>, tight: bool) -> ModelRequest<'s> {
        let policy = &self.policy;
        if policy.adaptive || self.window_cut().is_some() {
            return self.window_request(context, self.through.unwrap_or_default());
        }
        if tight
            && !policy.first_edit
            && !policy.preserves_request_prefix
            && context.can_compact_opening_discovery()
        {
            return context.opening_discovery_request(self.output_tokens);
        }
        let (source_history, omitted) = policy.source;
        let presentation = match (policy.first_edit, tight) {
            (true, _) => RequestPresentation::FirstEdit {
                source_history,
                omitted,
                low_budget: policy.limits.remaining_tokens
                    < policy
                        .preferred_output
                        .saturating_mul(if policy.budgeted_discovery { 3 } else { 2 }),
                expanded_source: policy.expand_first_edit && !tight,
                action: policy
                    .first_action
                    .zip(self.catalog.action_tools.as_deref()),
            },
            (_, true) => RequestPresentation::Tight {
                source_history,
                omitted,
            },
            _ => RequestPresentation::Standard,
        };
        context.request(
            policy.scope,
            self.output_tokens,
            policy.preserves_request_prefix,
            presentation,
        )
    }

    fn completion<'s>(&'s self, context: &'s Context<'_>) -> ModelRequest<'s> {
        let (history, omitted) = self.policy.source;
        let source = (!self.policy.preserves_request_prefix
            && self.policy.scope.profile.uses_source_view())
        .then(|| SourceView::retained(history, omitted))
        .flatten();
        if matches!(self.mode, RequestMode::VerifiedCloseout) {
            context.minimal_completion_request(self.output_tokens, source)
        } else {
            context.completion_request(self.output_tokens, source)
        }
    }

    fn review_decision<'s>(
        &'s self,
        context: &'s Context<'_>,
        review: &'s ContractReview,
        include_context: bool,
    ) -> Result<ModelRequest<'s>, Stop> {
        if include_context {
            return Ok(context.contract_review_request(
                review,
                usize::MAX,
                MIN_SOURCE_PREVIEW_BYTES,
                self.output_tokens,
                &[],
                true,
            ));
        }
        let evidence = review.complete_changed_lines().ok_or_else(|| {
            (
                RunOutcome::NeedsInput,
                "The final review could not retain every changed file.".into(),
            )
        })?;
        Ok(context.retained_review_request(review, &evidence, self.output_tokens))
    }

    fn repair_review<'s>(
        &'s self,
        context: &'s Context<'_>,
        repair: &ReviewRepair<'_>,
    ) -> Result<ModelRequest<'s>, Stop> {
        let source = self.review_source.as_ref().ok_or_else(|| {
            (
                RunOutcome::Blocked,
                "Missing regression review source.".to_string(),
            )
        })?;
        let catalog = &self.catalog;
        Ok(if self.focused_review_repair {
            context.focused_review_repair_request(
                repair.finding,
                source,
                &catalog.review_tools,
                self.output_tokens,
            )
        } else {
            let tools = if self.offer_support_read {
                &catalog.review_tools_with_read
            } else {
                &catalog.review_tools
            };
            context.review_repair_request(
                repair.finding,
                source,
                &catalog.review_support,
                tools,
                self.output_tokens,
            )
        })
    }

    // Exhaustive dispatch. Each mode owns its projection, not the admission decision.
    fn render<'s>(
        &'s self,
        context: &'s Context<'_>,
    ) -> Result<(ModelRequest<'s>, Option<VerificationEdits>), Stop> {
        let output_tokens = self.output_tokens;
        let Catalog {
            review_tools,
            compact_review_tools,
            compact_tools,
            cli_tools,
            ..
        } = &self.catalog;
        let mut verification_edits = None;
        let input = match self.mode {
            RequestMode::Full {
                tighten_source_view,
            } => self.full(context, tighten_source_view),
            RequestMode::CompactDelivery { example_limit } => {
                context.compact_delivery_request(compact_tools, output_tokens, example_limit)
            }
            RequestMode::CliContract(facts) => {
                context.cli_contract_request(facts, cli_tools, output_tokens)
            }

            RequestMode::VerificationRepair {
                failures,
                edit_ready,
            } => {
                let tools = self.catalog.verification(self.offer_support_read);
                let request = context.verification_request(
                    failures,
                    output_tokens,
                    tools,
                    &self.evidence.verification_windows,
                    edit_ready,
                );
                verification_edits = request.edits;
                request.projection
            }
            RequestMode::Repair(repair) | RequestMode::CompactRepair(repair) => repair.request(
                context,
                output_tokens,
                matches!(self.mode, RequestMode::CompactRepair(_)),
            ),
            RequestMode::Completion | RequestMode::VerifiedCloseout => self.completion(context),
            RequestMode::ReviewCloseout(_, delta) => {
                context.review_closeout_request(delta, output_tokens)
            }
            RequestMode::RetainedReview(review, evidence) => {
                context.retained_review_request(review, evidence, output_tokens)
            }

            RequestMode::ReviewDecision {
                review,
                include_context,
            } => self.review_decision(context, review, include_context)?,
            RequestMode::AssertionCloseout => {
                crate::run::diagnostic_repair::assertion::closeout(context, output_tokens)
            }
            RequestMode::ReviewAssertion(finding) => {
                context.regression_assertion_request(finding, output_tokens, review_tools)
            }

            RequestMode::ReviewRepair(repair) => self.repair_review(context, repair)?,
            RequestMode::CompactNamedReview(review) => context
                .compact_named_review_request(review, output_tokens, compact_review_tools)
                .unwrap_or_else(|| {
                    context.contract_review_request(
                        review,
                        MIN_DIFF_PREVIEW_BYTES,
                        MIN_SOURCE_PREVIEW_BYTES,
                        output_tokens,
                        review_tools,
                        true,
                    )
                }),
            RequestMode::ContractReview {
                review,
                diff_bytes,
                observation_bytes,
                compact,
            } => context.contract_review_request(
                review,
                diff_bytes,
                observation_bytes,
                output_tokens,
                self.catalog.review(compact),
                compact || self.policy.review_near_limit,
            ),
        };
        Ok((input, verification_edits))
    }

    pub(super) fn project<'s>(&'s self, context: &'s Context<'_>) -> Result<Projection<'s>, Stop> {
        let Policy {
            adaptive,
            preserves_request_prefix,
            preserve_output,
            first_action,
            preferred_output,
            recovery,
            limits,
            ..
        } = self.policy;
        let verified_resume = limits.verified_resume;
        let mode = self.mode;
        let (mut input, verification_edits) = self.render(context)?;
        let window_cut = self.window_cut();
        if let Some(cut) = window_cut.filter(|_| !matches!(mode, RequestMode::Full { .. })) {
            // Preserve settled native tool batches while retaining the focused mode's
            // tool policy. Its trusted step instructions belong at the current turn.
            append_focused_context(&mut input, self.window_request(context, cut));
        }
        if verified_resume {
            // Keep definitions for native history. The wire choice and runtime
            // completion gate both prohibit new tools.
            input.tools = context.tools;
            input.allow_tools = false;
            input.items.push(PromptItem::Feedback(
                r#"Recovered the exact workspace with current passing checks. Close out that snapshot without running tools or editing. Review the retained evidence. Reply with only {"outcome":"finish","message":"..."} or {"outcome":"needs_input","message":"..."} for a concrete remaining gap."#.into(),
            ));
        }
        let tool_recovery_batch = recovery.and_then(|(id, batch)| {
            Context::append_tool_recovery(&mut input, batch);
            (input.allow_tools && !input.tools.is_empty()).then_some(id)
        });

        let allowed_actions = self.allowed(context, &mut input);
        if preserve_output && !adaptive {
            input.max_output_tokens = preferred_output;
        }
        if let Some(projection) = limits.memory.and_then(|memory| memory.projection(true)) {
            input.items.push(PromptItem::TaskProjection(projection));
        }
        let first_action = match mode {
            RequestMode::Full { .. } => first_action,
            _ => None,
        };
        let preserves_prefix = preserves_request_prefix
            && input
                .items
                .iter()
                .any(|item| matches!(item, PromptItem::AssistantReplay(_)));

        Ok(Projection {
            input,
            first_action,
            allowed_actions,
            tool_recovery_batch: tool_recovery_batch.map(str::to_owned),
            preserves_prefix,
            verification_edit: self.verification(context, verification_edits)?,
        })
    }
}
