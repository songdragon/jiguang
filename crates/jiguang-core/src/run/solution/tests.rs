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
        criterion_id: "compile".into(),
        argv: vec![],
        exit_code: Some(exit),
        before: workspace.clone(),
        after: Some(workspace.clone()),
        no_tests_executed: false,
        legacy: false,
    }));
    ToolExchange {
        intent: intent("check", call, Effect::Command),
        result,
    }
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
        task_revision: 1,
        event_cursor: ledger.version,
        through_exchange: ledger.history.len() - 1,
        native_history_start: 0,
        workspace: initial.clone(),
        reason: CheckpointReason::ModelWindow,
    });
    assert!(guidance(&ledger, &initial).contains("Current step step"));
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
    ledger.history.push(check_receipt(compile, &modified, 0));
    let behavior = next_tool(&ledger, &run, &modified).unwrap();
    assert!(matches!(&behavior, ToolCall::VerifyCommand { argv } if argv == &["cargo", "test"]));
    ledger.history.push(check_receipt(behavior, &modified, 0));
    assert!(
        next_tool(&ledger, &run, &modified).is_none(),
        "checked step must not be dispatched again"
    );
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
    assert!(validate_submission(&mut false_claim, &ledger, &run, Some(&state)).is_err());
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
    assert!(guidance(&ledger, &snapshot("before")).contains("first successful source read"));
}
