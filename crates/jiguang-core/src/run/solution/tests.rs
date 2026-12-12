use crate::{
    context::checkpoint::{CheckpointReason, ContextCheckpoint},
    event::{Envelope, Event},
    model::ModelBinding,
    ports::{Effect, FileChange, FileReadDigest, ToolIntent, ToolResult, VerificationEvidence},
    profile::ProfileId,
    run::Budget,
    solution::{Revision, Solution},
    task::{AcceptanceCriterion, Task},
};

use super::*;

fn snapshot(key: &str) -> Snapshot {
    Snapshot {
        fingerprint: key.into(),
        head: Some("head".into()),
    }
}

fn ledger() -> Ledger {
    Ledger::replay(vec![Envelope {
        schema_version: 1,
        task_id: "task".into(),
        seq: 1,
        at_ms: 0,
        run_id: None,
        event: Event::TaskCreated {
            task: Task {
                id: "task".into(),
                revision: 1,
                goal: "Add an observable checked behavior.".into(),
                constraints: vec![],
                acceptance_criteria: vec![AcceptanceCriterion {
                    id: "compile".into(),
                    requirement: "Build succeeds.".into(),
                    argv: vec!["cargo".into(), "check".into()],
                    kind: None,
                    after_write: None,
                }],
                allowed_commands: vec![],
            },
            initial_run_settings: None,
            documents: vec![],
        },
    }])
    .unwrap()
}

fn run() -> Run {
    Run {
        id: "run".into(),
        resumed_from: None,
        task_revision: 1,
        baseline: snapshot("before"),
        baseline_diff: None,
        model: ModelBinding::Fake {
            script: "unused".into(),
        },
        profile: ProfileId::BaselineV4,
        client: None,
        budget: Budget::default(),
        user_input: String::new(),
        granted_commands: vec![vec!["cargo".into(), "test".into()]],
        format_on_closeout: None,
        review_before_completion: false,
        repair_regression: None,
        acknowledge_uncertain: false,
    }
}

const SOURCE: &str = "src/main.rs";
const DIGEST: &str = "1111111111111111111111111111111111111111111111111111111111111111";

fn intent(id: &str, call: ToolCall, effect: Effect) -> ToolIntent {
    ToolIntent {
        execution_id: id.into(),
        batch_id: None,
        call,
        effect,
        replay: None,
    }
}

fn read(id: &str, digest: &str) -> ToolExchange {
    let mut result = ToolResult::new(ToolStatus::Ok, "1 | fn main() {}");
    result.file_read_sha256 = Some(Box::new(FileReadDigest(digest.into())));
    ToolExchange {
        intent: intent(
            id,
            ToolCall::ReadFile {
                path: SOURCE.into(),
                start_line: Some(1),
                end_line: Some(4),
            },
            Effect::ReadOnly,
        ),
        result,
    }
}

fn proposal() -> Solution {
    serde_json::from_value(json!({
        "problem": {"current":"No output.","expected":[{"id":"behavior","observation":"Print the result."}],"constraints":[]},
        "evidence": [{"id":"source","read_execution_id":"read","path":SOURCE,"sha256":DIGEST,"symbol":"fn main","finding":"The CLI enters main."}],
        "approach": {"flow":"Return from main.","invariants":["No filesystem changes."],"failure_handling":"Propagate I/O errors."},
        "steps": [{"id":"step","covers":["behavior"],"behavior":"Connected output.","entrypoint":SOURCE,
            "paths":[SOURCE],"criterion_id":"compile","evidence_ids":["source"],
            "behavior_check":{"kind":"authorized_command","argv":["cargo","test"],"expected_signal":"The test actually runs."}}]
    })).unwrap()
}

fn accept(ledger: &mut Ledger, id: &str, proposal: Solution, work: &Snapshot) {
    let intent = intent(
        id,
        ToolCall::SubmitSolution {
            solution: Box::new(proposal.clone()),
        },
        Effect::ReadOnly,
    );
    let result = record_submission(&intent, &proposal, ledger, Ok(work.clone()));
    ledger.history.push(ToolExchange { intent, result });
}

fn check_receipt(call: ToolCall, workspace: &Snapshot, exit: i32) -> ToolExchange {
    let (criterion_id, argv) = match &call {
        ToolCall::Verify { criterion_id } if criterion_id == "format" => (
            criterion_id.clone(),
            ["cargo", "fmt", "--all", "--", "--check"]
                .map(str::to_owned)
                .to_vec(),
        ),
        ToolCall::Verify { criterion_id } if criterion_id == "quality" => (
            criterion_id.clone(),
            ["cargo", "clippy", "--", "-D", "warnings"]
                .map(str::to_owned)
                .to_vec(),
        ),
        ToolCall::Verify { criterion_id } => {
            (criterion_id.clone(), vec!["cargo".into(), "check".into()])
        }
        ToolCall::VerifyCommand { argv } => (String::new(), argv.clone()),
        _ => panic!("expected a verification intent"),
    };
    let mut result = ToolResult::new(
        if exit == 0 {
            ToolStatus::Ok
        } else {
            ToolStatus::Error
        },
        "A program check completed.",
    );
    result.verification_evidence = Some(Box::new(VerificationEvidence {
        task_revision: 1,
        criterion_id,
        argv,
        exit_code: Some(exit),
        before: workspace.clone(),
        after: Some(workspace.clone()),
        no_tests_executed: false,
        cargo_test: None,
        isolated_input: None,
        legacy: false,
    }));
    ToolExchange {
        intent: intent("check", call, Effect::Command),
        result,
    }
}

#[test]
fn interrupted_repair_only_reuses_source_with_matching_durable_failure() {
    let verified = snapshot("after");
    let changed = snapshot("external-edit");
    let check = || ToolCall::Verify {
        criterion_id: "compile".into(),
    };
    for (baseline, later_check, keep_source) in [
        (&verified, None, true),
        (&changed, None, false),
        (&verified, Some(&changed), false),
    ] {
        let mut ledger = ledger();
        let previous = run();
        ledger.run = Some(previous.clone());
        ledger.history.push(read("original", DIGEST));
        ledger.history.push(check_receipt(check(), &verified, 7));
        if let Some(later) = later_check {
            ledger.history.push(check_receipt(check(), later, 0));
        }
        ledger.report = Some(crate::run::report(
            &ledger,
            crate::run::RunOutcome::Interrupted,
            "The previous owner was lost.",
            None,
        ));
        ledger
            .apply(Envelope {
                schema_version: 1,
                task_id: ledger.task.id.clone(),
                seq: ledger.version + 1,
                at_ms: 0,
                run_id: Some("resume".into()),
                event: Event::RunStarted {
                    run: Run {
                        id: "resume".into(),
                        resumed_from: Some(previous.id.clone()),
                        baseline: baseline.clone(),
                        ..previous
                    },
                },
            })
            .unwrap();
        assert_eq!(!ledger.current_revision_source().is_empty(), keep_source);
    }
}

fn validate_submission(
    proposal: &mut crate::solution::Solution,
    ledger: &Ledger,
    run: &Run,
    state: Option<&State<'_>>,
) -> Result<(), String> {
    super::submission::validate_submission(proposal, ledger, run, state).map_err(|issues| {
        issues
            .iter()
            .map(|issue| issue.display())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

#[test]
fn accepts_only_current_read_and_existing_command_grant() {
    let mut ledger = ledger();
    ledger.history.push(read("read", DIGEST));
    let run = run();
    let mut proposal = proposal();
    validate_submission(&mut proposal, &ledger, &run, None).unwrap();
    let mut spoof = proposal.clone();
    spoof.evidence[0].read_execution_id = "fake-receipt".into();
    assert!(
        validate_submission(&mut spoof, &ledger, &run, None)
            .unwrap_err()
            .starts_with("solution.evidence[0].read_execution_id:")
    );
    let mut revoked = run.clone();
    revoked.granted_commands.clear();
    assert!(
        validate_submission(&mut proposal, &ledger, &revoked, None)
            .unwrap_err()
            .contains("exact authorized argv")
    );
    ledger.history.push(read("new-read", &"f".repeat(64)));
    assert!(
        validate_submission(&mut proposal, &ledger, &run, None)
            .unwrap_err()
            .contains("version is stale")
    );
}

#[test]
fn citation_feedback_is_scoped_to_the_failed_field_and_exact_read() {
    let mut ledger = ledger();
    let run = run();
    let mut original = read("read", DIGEST);
    original.result.output = "1 |     Status {\n2 |     fn apply(\n[preview truncated]".into();
    ledger.history.push(original);
    let mut proposal = proposal();
    proposal.evidence[0].symbol = "Action::Status".into();
    let error = validate_submission(&mut proposal, &ledger, &run, None).unwrap_err();
    assert!(error.starts_with("solution.evidence[0].symbol:"));
    assert!(error.contains("L1 \"Status {\""));
    proposal.evidence[0].symbol = "Status {".into();
    validate_submission(&mut proposal, &ledger, &run, None).unwrap();

    for symbol in ["Ledger::apply", "fn apply(", "[preview truncated]", " "] {
        proposal.evidence[0].symbol = symbol.into();
        let error = validate_submission(&mut proposal, &ledger, &run, None).unwrap_err();
        assert!(error.starts_with("solution.evidence[0].symbol:"));
        assert!(!error.contains("L2") && !error.contains("fn apply("));
    }
    proposal.evidence[0].path = Some("src/other.rs".into());
    let error = validate_submission(&mut proposal, &ledger, &run, None).unwrap_err();
    assert!(error.starts_with("solution.evidence[0].path:"));
    assert!(error.contains(SOURCE) && !error.contains("Status"));
    proposal.evidence[0].path = Some(SOURCE.into());
    proposal.evidence[0].sha256 = Some("wrong".into());
    let error = validate_submission(&mut proposal, &ledger, &run, None).unwrap_err();
    assert!(error.starts_with("solution.evidence[0].sha256:"));
    assert!(error.contains(DIGEST) && !error.contains("Status"));
}

#[test]
fn a_multi_file_write_invalidates_only_the_changed_read_receipts() {
    let mut ledger = ledger();
    ledger.history.push(read("read", DIGEST));
    let citation = proposal().evidence.remove(0);
    let mut other = read("other", DIGEST);
    let ToolCall::ReadFile { path, .. } = &mut other.intent.call else {
        unreachable!()
    };
    *path = "src/other.rs".into();
    ledger.history.push(other);
    let digest = "a".repeat(64);
    let change = |path: &str, after: &str| FileChange {
        path: path.into(),
        before: Some(DIGEST.into()),
        after: after.into(),
        preserve_displaced: true,
    };
    ledger.history.push(ToolExchange {
        intent: intent(
            "batch-write",
            ToolCall::ApplyPatch { edits: vec![] },
            Effect::Files(vec![
                change(SOURCE, &digest),
                change("src/other.rs", DIGEST),
            ]),
        ),
        result: ToolResult::new(ToolStatus::Ok, "Mixed edits settled."),
    });
    let error = super::evidence::bind_diagnostic(&ledger, &citation, 0).unwrap_err();
    assert_eq!(
        error.code,
        crate::tool_validation::DiagnosticCode::StaleReadReceipt
    );
    assert_eq!(error.field, "solution.evidence[0].read_execution_id");
    assert!(error.message.contains("src/main.rs"));
    let other = SourceEvidence {
        path: None,
        sha256: None,
        read_execution_id: "other".into(),
        ..citation.clone()
    };
    super::evidence::bind(&ledger, &other).unwrap();
    ledger.history.push(read("fresh", &digest));
    let fresh = SourceEvidence {
        read_execution_id: "fresh".into(),
        ..other.clone()
    };
    super::evidence::bind(&ledger, &fresh).unwrap();
}

#[test]
fn compact_evidence_and_legacy_evidence_bind_to_the_same_plan() {
    let mut ledger = ledger();
    let run = run();
    ledger.history.push(read("read", DIGEST));
    let legacy = proposal();
    let mut compact = legacy.clone();
    compact.evidence[0].path = None;
    compact.evidence[0].sha256 = None;
    let wire = json!({"solution": compact});
    for key in ["path", "sha256"] {
        let mut invalid = wire.clone();
        invalid["solution"]["evidence"][0][key] = serde_json::Value::Null;
        let message = crate::solution::decode_submission(&invalid).unwrap_err();
        assert!(message.contains(&format!("solution.evidence[0].{key}")));
    }
    let ToolCall::SubmitSolution {
        solution: mut decoded,
    } = crate::solution::decode_submission(&wire).unwrap()
    else {
        panic!("expected a proposal")
    };
    validate_submission(&mut decoded, &ledger, &run, None).unwrap();
    assert_eq!(*decoded, legacy);

    ledger.history.push(read("new-read", &"a".repeat(64)));
    assert!(
        validate_submission(&mut compact, &ledger, &run, None)
            .unwrap_err()
            .contains("version is stale")
    );
}

#[test]
fn reports_evidence_and_step_errors_together_without_resolving_ambiguous_paths() {
    let mut ledger = ledger();
    let run = run();
    ledger.history.push(read("read", DIGEST));
    let mut other = read("other", DIGEST);
    let ToolCall::ReadFile { path, .. } = &mut other.intent.call else {
        unreachable!()
    };
    *path = "src/other.rs".into();
    ledger.history.push(other);
    let mut proposal = proposal();
    let mut second = proposal.evidence[0].clone();
    second.id = "second".into();
    second.read_execution_id = "other".into();
    second.path = None;
    proposal.evidence.push(second);
    let mut invalid = proposal.evidence[0].clone();
    invalid.id = "invalid".into();
    invalid.sha256 = Some("incorrect".into());
    proposal.evidence.push(invalid);
    proposal.steps[0].evidence_ids.push("second".into());
    proposal.steps[0].paths.push("src/other.rs".into());
    proposal.steps[0].entrypoint = "Thing::main".into();
    let diagnostic = validate_submission(&mut proposal, &ledger, &run, None).unwrap_err();
    assert!(diagnostic.contains("solution.evidence[2].sha256:"));
    assert!(diagnostic.contains("solution.steps[0].entrypoint:"));
    assert!(diagnostic.contains("Entry-point candidates: [\"src/main.rs\",\"src/other.rs\"]"));
    assert_eq!(proposal.steps[0].entrypoint, "Thing::main");
    assert!(proposal.evidence[1].path.is_none());
}

#[test]
fn dispatch_survives_serialized_history_and_schedules_checks_after_real_edits() {
    let mut ledger = ledger();
    ledger.task.acceptance_criteria.push(AcceptanceCriterion {
        id: "format".into(),
        requirement: "Format the result.".into(),
        argv: ["cargo", "fmt", "--all", "--", "--check"]
            .map(str::to_owned)
            .to_vec(),
        kind: None,
        after_write: None,
    });
    ledger.task.acceptance_criteria.push(AcceptanceCriterion {
        id: "quality".into(),
        requirement: "Pass explicitly registered Clippy.".into(),
        argv: ["cargo", "clippy", "--", "-D", "warnings"]
            .map(str::to_owned)
            .to_vec(),
        kind: None,
        after_write: None,
    });
    let run = run();
    let initial = snapshot("before");
    let modified = snapshot("after");
    ledger.history.push(read("read", DIGEST));
    let mut proposal = proposal();
    proposal.evidence[0].path = None;
    proposal.evidence[0].sha256 = None;
    validate_submission(&mut proposal, &ledger, &run, None).unwrap();
    assert_eq!(proposal.evidence[0].location(), Some((SOURCE, DIGEST)));
    accept(&mut ledger, "proposal", proposal, &initial);
    let call = next_tool(&ledger, &run, &initial).unwrap();
    assert!(
        matches!(&call, ToolCall::PlanChange { solution_step: Some(binding), .. }
        if binding.solution_id == "proposal" && binding.version == 1 && binding.step_id == "step")
    );
    ledger.history.push(ToolExchange {
        intent: intent("selection", call, Effect::ReadOnly),
        result: change_plan::record_selection(Ok(initial.clone())),
    });
    ledger.history = serde_json::from_value(json!(ledger.history)).unwrap();
    ledger.context_checkpoint = Some(ContextCheckpoint {
        required_documents: vec![],
        task_revision: 1,
        event_cursor: ledger.version,
        through_exchange: ledger.history.len() - 1,
        native_history_start: 0,
        workspace: initial.clone(),
        reason: CheckpointReason::ModelWindow,
    });
    assert!(guidance(&ledger, &initial, false, None).contains("Current step step"));
    assert!(
        next_tool(&ledger, &run, &initial).is_none(),
        "already settled selection"
    );
    ledger.history.push(ToolExchange {
        intent: intent(
            "edit",
            ToolCall::ApplyPatch { edits: vec![] },
            Effect::Files(vec![FileChange {
                path: SOURCE.into(),
                before: Some(DIGEST.into()),
                after: "changed".into(),
                preserve_displaced: true,
            }]),
        ),
        result: ToolResult::new(ToolStatus::Ok, "source changed"),
    });
    let compile = next_tool(&ledger, &run, &modified).unwrap();
    assert!(matches!(&compile, ToolCall::Verify { criterion_id } if criterion_id == "compile"));
    let correct_compile = check_receipt(compile, &modified, 0);
    let mut wrong_compile = correct_compile.clone();
    wrong_compile
        .result
        .verification_evidence
        .as_mut()
        .unwrap()
        .argv = vec!["cargo".into(), "metadata".into()];
    ledger.history.push(wrong_compile);
    let scheduled_after_wrong_build = next_tool(&ledger, &run, &modified);
    assert!(guidance(&ledger, &modified, false, None).contains("executed command does not match"));
    let mut failed_compile = check_receipt(
        ToolCall::Verify {
            criterion_id: "compile".into(),
        },
        &modified,
        1,
    );
    failed_compile.intent.execution_id = "compile-failure".into();
    failed_compile.result.output =
        "Command [cargo, check] failed\nstdout:\n\nstderr:\nerror: missing implementation".into();
    ledger.history.push(failed_compile);
    let full = guidance(&ledger, &modified, false, None);
    let compact = guidance(&ledger, &modified, true, None);
    assert!(full.contains("Command [cargo, check]"));
    assert!(!compact.contains("Command [cargo, check]"));
    for required in [
        "Current step step",
        "compile-failure",
        "error: missing implementation",
    ] {
        assert!(compact.contains(required));
    }
    ledger.history.push(correct_compile);
    let behavior = next_tool(&ledger, &run, &modified).unwrap();
    assert!(matches!(&behavior, ToolCall::VerifyCommand { argv } if argv == &["cargo", "test"]));
    let correct_behavior = check_receipt(behavior, &modified, 0);
    let mut wrong_behavior = correct_behavior.clone();
    wrong_behavior
        .result
        .verification_evidence
        .as_mut()
        .unwrap()
        .task_revision = 0;
    ledger.history.push(wrong_behavior);
    assert_eq!(
        (
            scheduled_after_wrong_build,
            delivery_pending(&ledger, &modified, crate::profile::ProfileId::BaselineV4)
        ),
        (None, true),
        "wrong-command builds must not schedule behavior, and old-revision behavior must not settle it"
    );
    assert!(verified_solution_outcomes(&ledger, &modified).is_empty());
    assert!(
        guidance(&ledger, &modified, false, None)
            .contains("evidence was recorded for an earlier task revision")
    );
    let mut different_command = correct_behavior.clone();
    different_command
        .result
        .verification_evidence
        .as_mut()
        .unwrap()
        .argv
        .push("--doc".into());
    ledger.history.push(different_command);
    assert!(delivery_pending(
        &ledger,
        &modified,
        crate::profile::ProfileId::BaselineV4
    ));
    assert!(guidance(&ledger, &modified, false, None).contains("executed command does not match"));
    let mut finish = ModelReply {
        turn: ModelTurn::Finish {
            message: "All checks passed.".into(),
        },
        usage: None,
        assistant_replay: None,
    };
    assert!(validate_reply(&mut finish, &ledger, &run, &modified).is_err());
    ledger.history.push(correct_behavior);
    assert!(validate_reply(&mut finish, &ledger, &run, &modified).is_ok());
    let format = ToolCall::Verify {
        criterion_id: "format".into(),
    };
    assert_eq!(next_tool(&ledger, &run, &modified), Some(format.clone()));
    ledger.recovery_start = Some(0);
    assert!(next_tool(&ledger, &run, &modified).is_none());
    ledger.recovery_start = None;
    let mut failure = check_receipt(format.clone(), &modified, 1);
    failure.intent.execution_id = "format-failure".into();
    ledger.history.push(failure);
    let quality = ToolCall::Verify {
        criterion_id: "quality".into(),
    };
    assert_eq!(next_tool(&ledger, &run, &modified), Some(quality.clone()));
    let mut lint = check_receipt(quality.clone(), &modified, 101);
    lint.intent.execution_id = "clippy-failure".into();
    lint.result.output = "Clippy: too_many_arguments in the public entry point.".into();
    ledger.history.push(lint);
    assert!(next_tool(&ledger, &run, &modified).is_none());
    let instructions = guidance(&ledger, &modified, false, None);
    assert!(instructions.contains("format-failure"));
    assert!(instructions.contains("Problem contract: "));
    assert!(instructions.contains("Print the result."));
    ledger.history.push(check_receipt(format, &modified, 0));
    let instructions = guidance(&ledger, &modified, false, None);
    assert!(instructions.contains("clippy-failure"));
    assert!(instructions.contains("too_many_arguments"));
    assert!(!delivery_pending(
        &ledger,
        &modified,
        crate::profile::ProfileId::BaselineV4
    ));
    ledger.history.push(check_receipt(quality, &modified, 0));
    assert!(
        next_tool(&ledger, &run, &modified).is_none(),
        "checked step must not be dispatched again"
    );
}

#[test]
fn solution_rejects_duplicate_or_out_of_scope_required_edits() {
    let mut ledger = ledger();
    ledger.history.push(read("read", DIGEST));
    for paths in [vec![SOURCE, SOURCE], vec!["unapproved.rs"]] {
        let mut plan = proposal();
        plan.steps[0].required_edits = paths.into_iter().map(str::to_owned).collect();
        let error = validate_submission(&mut plan, &ledger, &run(), None).unwrap_err();
        assert!(
            error.contains("solution.steps[0].required_edits"),
            "{error}"
        );
    }
}

#[test]
fn checkpoint_source_refresh_preserves_tool_room_and_does_not_retry_a_failed_read() {
    let mut ledger = ledger();
    let mut run = run();
    let work = snapshot("before");
    let mut old_read = read("read", DIGEST);
    old_read.result.output = format!("{SOURCE} sha256={DIGEST}\n1 | fn main() {{}}\n");
    ledger.history.push(old_read);
    let mut plan = proposal();
    plan.steps[0].required_edits.push(SOURCE.into());
    validate_submission(&mut plan, &ledger, &run, None).unwrap();
    accept(&mut ledger, "proposal", plan, &work);
    let selection = next_tool(&ledger, &run, &work).unwrap();
    ledger.history.push(ToolExchange {
        intent: intent("selection", selection, Effect::ReadOnly),
        result: change_plan::record_selection(Ok(work.clone())),
    });
    ledger.source_history_start = ledger.history.len();
    assert!(recovery_reads(&ledger, &run, &work, 0).is_empty());
    run.budget.tools = 2;
    assert!(recovery_reads(&ledger, &run, &work, 1).is_empty());
    run.budget.tools = 3;
    assert_eq!(
        recovery_reads(&ledger, &run, &work, 1),
        [ToolCall::ReadFile {
            path: SOURCE.into(),
            start_line: Some(1),
            end_line: Some(1),
        }]
    );
    let mut failed = read("failed-refresh", DIGEST);
    failed.result = ToolResult::new(ToolStatus::Error, "The file is no longer available.");
    ledger.history.push(failed);
    assert!(recovery_reads(&ledger, &run, &work, 1).is_empty());
}

#[test]
fn checkpoint_source_refresh_restores_disjoint_pages_after_first_reads_of_other_files() {
    let mut ledger = ledger();
    let mut run = run();
    let work = snapshot("before");
    let helper = "src/helper.rs";
    let page = |id, path: &str, digest, row, body: &str| {
        let mut entry = read(id, digest);
        entry.intent.call = ToolCall::ReadFile {
            path: path.into(),
            start_line: Some(row),
            end_line: Some(row),
        };
        entry.result.output = format!("{path} sha256={digest}\n{row} | {body}\n");
        entry
    };
    ledger.history.extend([
        page("stale", SOURCE, "superseded", 400, "old implementation"),
        page("read", SOURCE, DIGEST, 1, "fn main() {}"),
        page("duplicate", SOURCE, DIGEST, 280, "fn finish() {}"),
        page("tail", SOURCE, DIGEST, 280, "fn finish() {}"),
        page("helper", helper, DIGEST, 8, "fn helper() {}"),
    ]);
    let through = ledger.history.len();
    let mut plan = proposal();
    plan.steps[0].paths.push(helper.into());
    plan.steps[0].required_edits = vec![SOURCE.into(), helper.into()];
    validate_submission(&mut plan, &ledger, &run, None).unwrap();
    accept(&mut ledger, "proposal", plan, &work);
    let selection = next_tool(&ledger, &run, &work).unwrap();
    ledger.history.push(ToolExchange {
        intent: intent("selection", selection, Effect::ReadOnly),
        result: change_plan::record_selection(Ok(work.clone())),
    });
    ledger.source_history_start = ledger.history.len();
    let focused_read = |path: &str, row| ToolCall::ReadFile {
        path: path.into(),
        start_line: Some(row),
        end_line: Some(row),
    };
    let expected = [
        focused_read(SOURCE, 280),
        focused_read(helper, 8),
        focused_read(SOURCE, 1),
    ];
    run.budget.tools = 5;
    assert_eq!(recovery_reads(&ledger, &run, &work, through), expected[..2]);
    run.budget.tools = 10;
    assert_eq!(recovery_reads(&ledger, &run, &work, through), expected);

    let fresh_digest = "new-workspace-version";
    ledger.history.push(page(
        "refreshed-tail",
        SOURCE,
        fresh_digest,
        280,
        "fn finish() {}",
    ));
    assert_eq!(
        recovery_reads(&ledger, &run, &work, through),
        [expected[2].clone(), expected[1].clone()],
        "a current page does not cover a disjoint archived range"
    );
    ledger.history.push(page(
        "newer-head",
        SOURCE,
        "another-version",
        1,
        "fn main() {}",
    ));
    assert_eq!(
        recovery_reads(&ledger, &run, &work, through),
        expected[..2],
        "a page read against a superseded version cannot suppress the refresh"
    );
    ledger.history.push(page(
        "newer-tail",
        SOURCE,
        "another-version",
        280,
        "fn finish() {}",
    ));
    assert_eq!(
        recovery_reads(&ledger, &run, &work, through),
        expected[1..2],
        "both retained pages of the current version cover the source"
    );
    assert_eq!(
        recovery_reads(&ledger, &run, &work, ledger.history.len()),
        expected,
        "pages about to be removed cannot replace a retained current read"
    );
}

#[test]
fn a_required_edit_must_be_confirmed_and_still_present_before_the_step_check() {
    let mut ledger = ledger();
    let run = run();
    let initial = snapshot("before");
    let halfway = snapshot("halfway");
    let together = snapshot("ready");
    let helper = "src/helper.rs";
    ledger.history.push(read("read", DIGEST));
    let mut plan = proposal();
    plan.steps[0]
        .paths
        .extend([helper.into(), "src/optional.rs".into()]);
    plan.steps[0].required_edits = vec![SOURCE.into(), helper.into()];
    validate_submission(&mut plan, &ledger, &run, None).unwrap();
    let reloaded: Solution = serde_json::from_value(json!(plan)).unwrap();
    assert_eq!(plan, reloaded);
    accept(&mut ledger, "proposal", reloaded, &initial);
    let selection = next_tool(&ledger, &run, &initial).unwrap();
    ledger.history.push(ToolExchange {
        intent: intent("selection", selection, Effect::ReadOnly),
        result: change_plan::record_selection(Ok(initial)),
    });
    let edit = |path: &str, before: &str, after: &str, status| ToolExchange {
        intent: intent(
            "edit",
            ToolCall::ApplyPatch { edits: vec![] },
            Effect::Files(vec![FileChange {
                path: path.into(),
                before: Some(before.into()),
                after: after.into(),
                preserve_displaced: true,
            }]),
        ),
        result: ToolResult::new(status, "edit receipt"),
    };
    let check = ToolCall::Verify {
        criterion_id: "compile".into(),
    };
    ledger
        .history
        .push(edit(SOURCE, DIGEST, "changed", ToolStatus::Ok));
    assert!(defers_triggered_check(&ledger, &halfway, "compile"));
    assert!(defers_automatic_closeout(&ledger, &halfway));
    assert!(!defers_triggered_check(&ledger, &halfway, "unrelated"));
    assert!(next_tool(&ledger, &run, &halfway).is_none());

    ledger
        .history
        .push(check_receipt(check.clone(), &halfway, 1));
    let next = guidance(&ledger, &halfway, false, None);
    assert!(next.contains("Complete the required edits in [\"src/helper.rs\"]"));
    assert!(!next.contains("Repair within the step"));
    ledger
        .history
        .push(check_receipt(check.clone(), &halfway, 0));
    ledger
        .history
        .push(edit(helper, "old", "old", ToolStatus::Ok));
    ledger
        .history
        .push(edit(helper, "old", "new", ToolStatus::Error));
    assert!(delivery_pending(
        &ledger,
        &halfway,
        crate::profile::ProfileId::BaselineV4
    ));
    assert!(next_tool(&ledger, &run, &halfway).is_none());

    ledger
        .history
        .push(edit(helper, "old", "new", ToolStatus::Ok));
    assert_eq!(next_tool(&ledger, &run, &together), Some(check.clone()));
    assert!(!defers_triggered_check(&ledger, &together, "compile"));
    assert!(!defers_automatic_closeout(&ledger, &together));
    ledger
        .history
        .push(edit(helper, "new", "old", ToolStatus::Ok));
    ledger.history = serde_json::from_value(json!(ledger.history)).unwrap();
    assert!(defers_triggered_check(&ledger, &halfway, "compile"));
    assert!(next_tool(&ledger, &run, &halfway).is_none());
    ledger
        .history
        .push(edit(helper, "old", "new", ToolStatus::Ok));
    ledger.history.push(check_receipt(check, &together, 0));
    let behavior = next_tool(&ledger, &run, &together).unwrap();
    assert!(matches!(behavior, ToolCall::VerifyCommand { .. }));
    ledger.history.push(check_receipt(behavior, &together, 0));
    assert!(!delivery_pending(
        &ledger,
        &together,
        crate::profile::ProfileId::BaselineV4
    ));
}

#[test]
fn revision_requires_counterevidence_and_preserves_expected_behavior() {
    let mut ledger = ledger();
    let run = run();
    let workspace = snapshot("before");
    ledger.history.push(read("read", DIGEST));
    let mut revised = proposal();
    accept(&mut ledger, "proposal", revised.clone(), &workspace);
    let check = ToolCall::Verify {
        criterion_id: "compile".into(),
    };
    ledger.history.push(check_receipt(check, &workspace, 1));
    let state = State::restore(&ledger, &workspace).unwrap();
    revised.revision_of = Some(Revision {
        solution_id: "proposal".into(),
        version: 1,
        reason: "The previous implementation assumes the wrong input interface.".into(),
        receipt_ids: vec!["check".into()],
    });
    validate_submission(&mut revised, &ledger, &run, Some(&state)).unwrap();
    let mut false_claim = revised.clone();
    false_claim.revision_of.as_mut().unwrap().receipt_ids = vec!["fabricated".into()];
    assert!(validate_submission(&mut false_claim, &ledger, &run, Some(&state)).is_err());
    false_claim = revised.clone();
    false_claim.problem.expected[0].observation = "Skip the requested output.".into();
    false_claim
        .problem
        .constraints
        .push("Write anywhere.".into());
    false_claim.steps[0].entrypoint = "Unbound::symbol".into();
    let errors = validate_submission(&mut false_claim, &ledger, &run, Some(&state)).unwrap_err();
    assert!(errors.contains("solution.problem.expected:"));
    assert!(errors.contains("solution.problem.constraints:"));
    assert!(errors.contains("solution.steps[0].entrypoint:"));
    false_claim.problem = revised.problem.clone();
    false_claim.steps[0]
        .entrypoint
        .clone_from(&revised.steps[0].entrypoint);
    validate_submission(&mut false_claim, &ledger, &run, Some(&state)).unwrap();
    accept(&mut ledger, "revision", revised, &workspace);
    let next = next_tool(&ledger, &run, &workspace).unwrap();
    assert!(
        matches!(next, ToolCall::PlanChange { solution_step: Some(binding), .. }
        if binding.solution_id == "proposal" && binding.version == 2)
    );
}

#[test]
fn check_failure_opens_bounded_read_only_counterevidence() {
    let proposal = proposal();
    let mut ledger = ledger();
    ledger.history.push(read("read", DIGEST));
    let anchor = super::evidence::bind(&ledger, &proposal.evidence[0]).unwrap();
    let plan = proposal.steps[0].change_plan(vec![anchor]);
    let work = snapshot("work");
    let failure = check_receipt(
        ToolCall::VerifyCommand {
            argv: vec!["cargo".into(), "test".into()],
        },
        &work,
        101,
    );
    let selected = Selected {
        plan: &plan,
        snapshot: work.clone(),
        progress: std::slice::from_ref(&failure),
    };
    let read = ToolRequest {
        call: ToolCall::ReadFile {
            path: "src/storage.rs".into(),
            start_line: Some(10),
            end_line: Some(40),
        },
        provider_call: None,
    };
    assert!(accepts_repair_reads(
        &selected,
        &failure,
        std::slice::from_ref(&read)
    ));
    let forbidden = ToolRequest {
        call: ToolCall::RunCommand {
            argv: vec!["cargo".into(), "test".into()],
        },
        provider_call: None,
    };
    assert!(!accepts_repair_reads(
        &selected,
        &failure,
        &[read, forbidden]
    ));
}

#[test]
fn directory_queries_do_not_prevent_first_usable_source_reads() {
    let mut ledger = ledger();
    let run = run();
    for (id, path) in [("guess", Some("wrong/path".into())), ("root", None)] {
        ledger.history.push(ToolExchange {
            intent: intent(id, ToolCall::ListFiles { path }, Effect::ReadOnly),
            result: ToolResult::new(ToolStatus::Ok, "Git workspace paths"),
        });
    }
    let accepted_read = ToolRequest {
        call: ToolCall::ReadFile {
            path: SOURCE.into(),
            start_line: Some(1),
            end_line: Some(400),
        },
        provider_call: None,
    };
    validate_calls(
        &mut [accepted_read],
        &ledger,
        &run,
        &snapshot("before"),
        None,
    )
    .unwrap();
    assert!(
        guidance(&ledger, &snapshot("before"), false, None)
            .contains("first successful source read")
    );
}

#[test]
fn recognizes_c2_anchor_outside_the_cited_read_even_after_recent_reads() {
    use crate::tool_validation::DiagnosticCode;

    let mut ledger = ledger();
    let run = run();
    let symbol = "#[arg(long, conflicts_with = \"events\")]";
    let mut prior = read("read-covering-82", DIGEST);
    prior.result.output = format!("81 | struct Args {{\n82 |     {symbol}\n83 |     events: bool");
    let mut cited = read("read-starting-280", DIGEST);
    cited.result.output = "280 | fn incompatible_range() {\n281 | }".into();
    ledger.history.extend([prior, cited]);
    for index in 0..18 {
        let mut extra = read(&format!("other-{index}"), DIGEST);
        let ToolCall::ReadFile { path, .. } = &mut extra.intent.call else {
            unreachable!()
        };
        *path = format!("src/other_{index}.rs");
        ledger.history.push(extra);
    }
    let mut proposal = proposal();
    proposal.evidence[0].symbol = symbol.into();
    proposal.evidence[0].read_execution_id = "read-starting-280".into();
    assert!(!guidance(&ledger, &snapshot("before"), false, None).contains("read-covering-82"));
    let issues = submission::validate_submission(&mut proposal, &ledger, &run, None).unwrap_err();
    let issue = &issues[0];
    assert_eq!(issue.field, "solution.evidence[0].read_execution_id");
    assert_eq!(issue.code, DiagnosticCode::ReceiptScopeMismatch);
    let proof = issue.source.as_ref().unwrap();
    assert_eq!((proof.start_line, proof.end_line), (82, 82));
    assert_eq!(proof.read_execution_id, "read-covering-82");
    assert_eq!(proof.sha256, DIGEST);
    assert!(proof.source.contains(symbol));
    assert_eq!(proposal.evidence[0].read_execution_id, "read-starting-280");
    proposal.evidence[0]
        .read_execution_id
        .clone_from(&proof.read_execution_id);
    submission::validate_submission(&mut proposal, &ledger, &run, None).unwrap();
}

#[test]
fn refuses_to_suggest_a_receipt_when_an_anchor_matches_two_locations() {
    let mut ledger = ledger();
    let mut older = read("first", DIGEST);
    older.result.output = "82 | fn main".into();
    let mut ambiguous = read("second", DIGEST);
    ambiguous.result.output = "177 | fn main".into();
    let mut cited = read("later", DIGEST);
    cited.result.output = "280 | fn other".into();
    ledger.history.extend([older, ambiguous, cited]);
    let mut proposal = proposal();
    proposal.evidence[0].read_execution_id = "later".into();
    let issues = submission::validate_submission(&mut proposal, &ledger, &run(), None).unwrap_err();
    assert_eq!(issues[0].field, "solution.evidence[0].symbol");
    assert!(issues[0].source.is_none());
}

#[test]
fn missing_anchor_receipt_can_be_refreshed_by_a_focused_read() {
    let mut ledger = ledger();
    let mut cited = read("wrong-range", DIGEST);
    cited.result.output = "280 | fn other".into();
    ledger.history.push(cited);
    let mut proposed = proposal();
    let symbol = "#[arg(long, conflicts_with = \"events\")]";
    proposed.evidence[0].symbol = symbol.into();
    proposed.evidence[0].read_execution_id = "wrong-range".into();

    let error = submission::validate_submission(&mut proposed, &ledger, &run(), None).unwrap_err();
    assert!(error[0].source.is_none());
    assert!(error[0].message.contains("Use a focused read"));

    let mut focused = read("fresh-focused-read", DIGEST);
    let ToolCall::ReadFile {
        start_line,
        end_line,
        ..
    } = &mut focused.intent.call
    else {
        unreachable!();
    };
    *start_line = Some(75);
    *end_line = Some(90);
    focused.result.output = format!("82 |     {symbol}");
    ledger.history.push(focused);
    proposed.evidence[0].read_execution_id = "fresh-focused-read".into();
    submission::validate_submission(&mut proposed, &ledger, &run(), None).unwrap();
    assert_eq!(proposed.evidence[0].symbol, symbol);
}

#[test]
fn adaptive_handoff_keeps_reads_independent_and_projects_verified_current_source() {
    let mut ledger = ledger();
    let initial = snapshot("before");
    let modified = snapshot("wired-upstream");
    let mut run = run();
    run.profile = ProfileId::Adaptive;
    ledger.history.push(read("read", DIGEST));
    let mut solution = proposal();
    let downstream = "src/downstream.rs";
    solution.steps[0].behavior_check = None;
    let mut step = solution.steps[0].clone();
    step.id = "downstream".into();
    step.entrypoint = downstream.into();
    step.paths = vec![downstream.into()];
    step.evidence_ids.clear();
    step.behavior = "Connect the downstream caller.".into();
    solution.steps.push(step);
    accept(&mut ledger, "proposal", solution, &initial);

    let plan = next_tool(&ledger, &run, &initial).unwrap();
    ledger.history.push(ToolExchange {
        intent: intent("selected", plan, Effect::ReadOnly),
        result: change_plan::record_selection(Ok(initial)),
    });
    let change = |path: &str| FileChange {
        path: path.into(),
        before: Some(DIGEST.into()),
        after: "new-sha".into(),
        preserve_displaced: false,
    };
    let outside = Effect::Files(vec![change(downstream)]);
    let refusal = write_scope_error(&ledger, &outside).unwrap();
    assert_eq!(
        refusal.diagnostics[0].code,
        DiagnosticCode::ReceiptScopeMismatch
    );
    assert!(write_scope_error(&ledger, &Effect::Files(vec![change(SOURCE)])).is_none());

    ledger.history.push(ToolExchange {
        intent: intent(
            "upstream-write",
            ToolCall::ApplyPatch { edits: vec![] },
            Effect::Files(vec![change(SOURCE)]),
        ),
        result: ToolResult::new(ToolStatus::Ok, "applied"),
    });
    let check = next_tool(&ledger, &run, &modified).unwrap();
    ledger.history.push(check_receipt(check, &modified, 0));
    let state = State::restore(&ledger, &modified).unwrap();
    assert_eq!(state.step().unwrap().id, "downstream");
    let mut calls = [ToolRequest {
        call: ToolCall::ReadFile {
            path: SOURCE.into(),
            start_line: Some(1),
            end_line: Some(200),
        },
        provider_call: None,
    }];
    assert!(validate_calls(&mut calls, &ledger, &run, &modified, Some(&state)).is_ok());
    let mut legacy = run.clone();
    legacy.profile = ProfileId::BaselineV4;
    assert!(validate_calls(&mut calls, &ledger, &legacy, &modified, Some(&state)).is_err());

    let upstream_read = next_tool(&ledger, &run, &modified).unwrap();
    let mut exchange = read("handoff-read", "new-sha");
    exchange.intent.call = upstream_read.clone();
    exchange.result.output = "1 | pub fn budget_report() {}".into();
    exchange.result.file_read_page = Some(Box::new(crate::ports::FileReadPage {
        first_line: 1,
        last_complete_line: Some(1),
        next_start_line: None,
        oversized_line: None,
    }));
    ledger.history.push(exchange);
    assert!(next_tool(&ledger, &run, &modified).is_none());
    let instructions = guidance(&ledger, &modified, false, Some(&|_, _| true));
    assert!(instructions.contains("pub fn budget_report()"));
    assert!(instructions.contains("handoff-read"));
    assert!(instructions.contains("upstream-write"));
    assert!(instructions.contains("checked_snapshot"));
    let invalidated = guidance(&ledger, &modified, false, Some(&|_, _| false));
    assert!(!invalidated.contains("pub fn budget_report()"));
    assert!(invalidated.contains("upstream-write"));
}
