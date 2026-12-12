use super::*;
// Only narrow the offered catalog. Execution still checks the original grants.
pub(super) struct Catalog<'a> {
    pub(super) review_tools: Vec<ToolSpec>,
    pub(super) review_tools_with_read: Vec<ToolSpec>,
    pub(super) compact_review_tools: Vec<ToolSpec>,
    pub(super) continuation_review_tools: Vec<ToolSpec>,
    pub(super) verification_tools: Vec<ToolSpec>,
    pub(super) verification_tools_with_read: Vec<ToolSpec>,
    pub(super) compact_tools: Vec<ToolSpec>,
    pub(super) cli_tools: Vec<ToolSpec>,
    pub(super) action_tools: Option<Vec<ToolSpec>>,
    pub(super) support_paths: Vec<String>,
    pub(super) review_support: Vec<SourceView<'a>>,
    pub(super) versioned: bool,
    pub(super) offer_support_read: bool,
    pub(super) cli_edit_ready: bool,
}

impl<'a> Catalog<'a> {
    pub(super) fn verification(&self, with_read: bool) -> &[ToolSpec] {
        if with_read {
            &self.verification_tools_with_read
        } else {
            &self.verification_tools
        }
    }
    pub(super) fn review(&self, compact: bool) -> &[ToolSpec] {
        if compact {
            &self.continuation_review_tools
        } else {
            &self.review_tools
        }
    }
    pub(super) fn new(context: &Context<'a>, policy: &Policy<'_>, e: &Evidence<'_>) -> Self {
        let first_action = policy.first_action;
        let review = e.review;
        let focused_description = e.focused_description;
        let review_repair = e.review_repair;
        let cli_contract = &e.cli_contract;
        let scoped_delivery = matches!(
            context.profile,
            crate::profile::ProfileId::DeepSeekFlashMessagesV16
                | crate::profile::ProfileId::DeepSeekFlashMessagesV17
                | crate::profile::ProfileId::DeepSeekFlashMessagesV18
                | crate::profile::ProfileId::DeepSeekFlashMessagesV19
        )
        .then_some(context.delivery)
        .flatten();
        let action_tools = first_action.map(|action| action.tools(context.tools, scoped_delivery));
        let cli_edit_ready = cli_contract
            .as_ref()
            .is_some_and(|facts| facts["ready_to_edit"] == true);

        let review_tools = review_catalog(context, policy.review_near_limit, e);
        let compact_review_tools: Vec<_> = review
            .and_then(|review| review.unmodified_named_path.as_deref())
            .into_iter()
            .flat_map(|path| {
                review_tools.iter().filter_map(move |tool| {
                    let mut tool = tool.clone();
                    match tool.name {
                        "read_file" if focused_description.is_some() => return None,
                        "read_file" | "edit_file" => {
                            tool.parameters["properties"]["path"]["enum"] =
                                serde_json::json!([path]);
                        }
                        "request_input" => {}
                        _ => return None,
                    }
                    Some(tool)
                })
            })
            .collect();
        let continuation_review_tools: Vec<_> = context
            .tools
            .iter()
            .filter(|tool| {
                matches!(
                    tool.name,
                    "read_file" | "edit_file" | "apply_patch" | "request_input"
                )
            })
            .cloned()
            .collect();
        let compact_tools = context
            .delivery
            .and_then(|plan| plan.compact_tools(context.tools))
            .unwrap_or_default();

        let cli_tools = cli_catalog(context, e, cli_edit_ready);
        let (verification_tools, versioned) = verification_catalog(context, e);
        let support_paths = support(context, e, policy.limits.remaining_requests);
        let support_read = context.verification_support_tool(&support_paths);
        let offer_support_read = support_read.is_some();
        let mut verification_tools_with_read = verification_tools.clone();
        let mut review_tools_with_read = review_tools.clone();
        if let Some(read) = support_read {
            if review_repair.is_some() {
                review_tools_with_read.push(read.clone());
            }
            verification_tools_with_read.push(read);
        }
        let review_support: Vec<_> = review_repair
            .into_iter()
            .flat_map(|repair| repair.support_reads(context.history).take(2))
            .filter_map(|(index, entry)| SourceView::from_read(index, entry))
            .collect();

        Self {
            review_tools,
            review_tools_with_read,
            compact_review_tools,
            continuation_review_tools,
            verification_tools,
            verification_tools_with_read,
            compact_tools,
            cli_tools,
            action_tools,
            support_paths,
            review_support,
            versioned,
            offer_support_read,
            cli_edit_ready,
        }
    }
}

fn review_catalog(
    context: &Context<'_>,
    review_near_limit: bool,
    e: &Evidence<'_>,
) -> Vec<ToolSpec> {
    let review = e.review;
    let review_repair = e.review_repair;
    let review_assertion = &e.review_assertion;
    let review_has_edit_source =
        review_near_limit && review.is_some_and(|review| context.has_review_hunk(review));
    let review_path = review_repair
        .map(|repair| repair.path)
        .or_else(|| review_assertion.as_ref().map(|finding| finding.path));
    if let Some(path) = review_path {
        let mut edit = crate::tool_specs::versioned_edit_tool();
        edit.parameters["properties"]["path"]["enum"] = serde_json::json!([path]);
        let mut tools = vec![edit];
        if review_repair.is_some() {
            tools.extend(
                context
                    .tools
                    .iter()
                    .filter(|tool| tool.name == "request_input")
                    .cloned(),
            );
        }
        tools
    } else if review.is_some() {
        context
            .tools
            .iter()
            .filter(|tool| {
                tool.name != "verify"
                    && (!review_has_edit_source
                        || tool.name != "read_file"
                        || review.is_some_and(|review| review.unmodified_named_path.is_some()))
                    && (!review_near_limit
                        || matches!(
                            tool.name,
                            "read_file"
                                | "edit_file"
                                | "apply_patch"
                                | "write_file"
                                | crate::tool_specs::CREATE_FILE_TOOL
                                | "request_input"
                        ))
            })
            .cloned()
            .collect()
    } else {
        Vec::new()
    }
}
fn cli_catalog(context: &Context<'_>, e: &Evidence<'_>, cli_edit_ready: bool) -> Vec<ToolSpec> {
    if e.cli_contract.is_none() {
        return Vec::new();
    }
    let (cli_dependency_path, wiring_path) = e.cli_paths();
    let pending = context.pending_creation;
    let mut files = context.task.named_files();
    files.retain(|path| pending != Some(std::path::Path::new(path)));
    files.retain(|path| Some(path.as_str()) != wiring_path);
    if let Some(target) = cli_dependency_path {
        files.retain(|path| path == target);
    }
    let mut readable = files.iter().map(String::as_str).collect::<Vec<_>>();
    readable.extend(
        Context::instruction_docs(context.project_instructions)
            .into_iter()
            .filter(|path| pending != Some(std::path::Path::new(path))),
    );
    readable.sort_unstable();
    readable.dedup();
    let baseline_edit =
        (!context.profile.uses_version_id()).then(crate::tool_specs::versioned_edit_tool);
    context
        .tools
        .iter()
        .chain(baseline_edit.as_ref())
        .filter_map(|tool| {
            cli_tool(
                tool,
                cli_edit_ready,
                wiring_path.is_some(),
                &readable,
                &files,
            )
        })
        .collect()
}
fn cli_tool(
    tool: &ToolSpec,
    cli_edit_ready: bool,
    wiring: bool,
    readable: &[&str],
    files: &[String],
) -> Option<ToolSpec> {
    let mut scoped = tool.clone();
    match scoped.name {
        "read_file" | "search" if cli_edit_ready => return None,
        "request_input" if wiring => return None,
        "read_file" if !readable.is_empty() => {
            scoped.parameters["properties"]["path"]["enum"] = serde_json::json!(readable);
        }
        "edit_file" if !files.is_empty() => {
            scoped.parameters["properties"]["path"]["enum"] = serde_json::json!(files);

            if wiring {
                simplify_wiring(&mut scoped);
            }
        }
        "search" if !files.is_empty() => {
            scoped.description = "Locate a missing Rust declaration in one named file. Search for the exact prefix `fn NAME(`.";
            scoped.parameters["properties"]["path"] =
                serde_json::json!({"type": "string", "enum": files});
        }
        "read_file" | "edit_file" | "request_input" => {}
        _ => return None,
    }
    Some(scoped)
}
fn simplify_wiring(scoped: &mut ToolSpec) {
    scoped.description = "Replace exact text at the given version.";
    if let Some(fields) = scoped.parameters["properties"].as_object_mut() {
        for field in fields
            .values_mut()
            .filter_map(serde_json::Value::as_object_mut)
        {
            field.remove("description");
        }
    }
}
fn verification_catalog(context: &Context<'_>, e: &Evidence<'_>) -> (Vec<ToolSpec>, bool) {
    let verification_edit = e.verification_edit;
    let current_failures = &e.current_failures;
    let runtime_repair = context.located_runtime_failure(current_failures);
    let verification_windows = &e.verification_windows;
    let versioned_verification = verification_edit
        .then(|| context.versioned_verification_path(current_failures, verification_windows))
        .flatten();
    let mut verification_tools: Vec<_> = context
        .tools
        .iter()
        .filter(|tool| {
            !verification_edit || matches!(tool.name, "apply_patch" | "edit_file" | "request_input")
        })
        .filter(|tool| tool.name != "list_files")
        .filter(|tool| tool.name != "run_command" || !context.granted_commands.is_empty())
        .cloned()
        .collect();
    if let Some(path) = versioned_verification {
        let mut edit = crate::tool_specs::versioned_edit_tool();
        let resume_fixture = context.has_resume_fixture_window(current_failures);
        if resume_fixture {
            edit.description =
                "Apply exact non-overlapping replacements at the displayed version_id.";
        }
        edit.parameters["properties"]["path"]["enum"] = serde_json::json!([path]);
        verification_tools.retain(|tool| tool.name == "request_input" && !resume_fixture);
        verification_tools.push(edit);
    } else if let Some((_, path, _)) = runtime_repair {
        verification_tools.retain(|tool| matches!(tool.name, "read_file" | "request_input"));
        if let Some(read) = verification_tools
            .iter_mut()
            .find(|tool| tool.name == "read_file")
        {
            read.parameters["properties"]["path"]["enum"] = serde_json::json!([path]);
        }
    }

    (verification_tools, versioned_verification.is_some())
}
fn support(context: &Context<'_>, e: &Evidence<'_>, remaining_requests: u64) -> Vec<String> {
    let review_repair = e.review_repair;
    if remaining_requests <= 1 || e.runtime_repair {
        Vec::new()
    } else if let Some(repair) = review_repair {
        if repair.support_reads(context.history).next().is_some() {
            Vec::new()
        } else {
            repair.support_paths(context.task, context.history)
        }
    } else if e.verification_edit {
        context.verification_support_paths(&e.verification_windows)
    } else {
        Vec::new()
    }
}
