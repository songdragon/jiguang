use super::*;
use jiguang_core::{
    run::{RunLoop, run_task_with_loop},
    task::AcceptanceKind,
};

fn edit() -> ModelTurn {
    ModelTurn::tool(ToolCall::WriteFile {
        path: "fixture.rs".into(),
        contents: "corrected".into(),
        expected_sha256: None,
    })
}

async fn attempt(
    task: Task,
    turns: impl Into<VecDeque<ModelTurn>>,
    results: impl Into<VecDeque<ToolStatus>>,
    budget: Budget,
    run_loop: RunLoop,
) -> (RunReport, RecordingModel, Ledger, Vec<Event>) {
    let mut store = MemoryStore::default();
    let mut ledger = Ledger::create(&mut store, task, None).unwrap();
    let mut tools = Fixture {
        generation: 0,
        results: results.into(),
    };
    let run = fixture_run(tools.current_snapshot(), budget);
    let mut model = RecordingModel {
        turns: turns.into(),
        requests: Vec::new(),
    };
    let report = run_task_with_loop(
        &mut ledger,
        &mut store,
        run,
        &mut model,
        &mut tools,
        RunControl {
            work: &WorkControl::default(),
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
        run_loop,
    )
    .await
    .unwrap();
    assert!(tools.results.is_empty());
    let events = store.0.into_iter().map(|envelope| envelope.event).collect();
    (report, model, ledger, events)
}

#[tokio::test]
async fn final_gate_reuses_the_same_requests_and_executes_only_the_missing_check() {
    let (baseline, plain, _, baseline_events) = attempt(
        task(),
        [edit(), done()],
        [ToolStatus::Ok],
        Budget::default(),
        RunLoop::Minimal,
    )
    .await;
    let (checked, gated, ledger, gate_events) = attempt(
        task(),
        [edit(), done()],
        [ToolStatus::Ok, ToolStatus::Ok],
        Budget::default(),
        RunLoop::MinimalWithCompletionGate,
    )
    .await;
    assert_eq!(plain.requests, gated.requests);
    assert_eq!(baseline.outcome, RunOutcome::Completed);
    assert_eq!(baseline.missing_criteria, ["check-1"]);
    assert!(
        !baseline_events
            .iter()
            .any(|event| matches!(event, Event::CompletionEvaluated { .. }))
    );
    assert_eq!(checked.outcome, RunOutcome::Completed);
    assert_eq!(checked.steps, baseline.steps);
    assert!(checked.missing_criteria.is_empty());
    assert!(gate_events.iter().any(|event| matches!(
        event,
        Event::CompletionEvaluated { missing, .. } if missing.is_empty()
    )));
    assert_eq!(
        ledger.history[1].intent.call,
        ToolCall::Verify {
            criterion_id: "check-1".into()
        }
    );
    assert!(ledger.history[1].intent.replay.is_none());

    let (already_verified, model, ledger, _) = attempt(
        task(),
        [edit(), verify(), done()],
        [ToolStatus::Ok, ToolStatus::Ok],
        Budget::default(),
        RunLoop::MinimalWithCompletionGate,
    )
    .await;
    assert_eq!(already_verified.outcome, RunOutcome::Completed);
    assert_eq!(model.requests.len(), 3);
    assert_eq!(ledger.history.len(), 2);
}

#[tokio::test]
async fn failure_receipt_reaches_repair_and_remains_in_history() {
    let (report, model, ledger, _) = attempt(
        task(),
        [done(), edit(), done()],
        [ToolStatus::Error, ToolStatus::Ok, ToolStatus::Ok],
        Budget::default(),
        RunLoop::MinimalWithCompletionGate,
    )
    .await;
    let diagnosed = model.requests[1]["items"].as_array().unwrap();
    let repaired = model.requests[2]["items"].as_array().unwrap();
    let observation = diagnosed
        .iter()
        .find(|item| item["kind"] == "observation")
        .unwrap();
    assert_eq!(observation["value"]["call"]["criterion_id"], "check-1");
    assert_eq!(observation["value"]["result"]["status"], "error");
    let feedback = diagnosed.last().unwrap()["value"].as_str().unwrap();
    assert!(feedback.contains("check-1 (the last attempt did not pass)"));
    assert!(repaired.starts_with(diagnosed));
    let (Some(failed), Some(passed)) = (
        ledger.history[0].result.verification_evidence.as_ref(),
        ledger.history[2].result.verification_evidence.as_ref(),
    ) else {
        panic!("Both checks must record verification evidence");
    };
    assert_ne!(failed.before, passed.before);
    assert_eq!(report.outcome, RunOutcome::Completed);
    assert!(report.missing_criteria.is_empty());
}

#[tokio::test]
async fn a_new_write_retires_passed_evidence_but_repeated_finish_does_not_rerun_a_failure() {
    let (report, _, ledger, _) = attempt(
        task(),
        [verify(), edit(), done(), done()],
        [ToolStatus::Ok, ToolStatus::Ok, ToolStatus::Error],
        Budget::default(),
        RunLoop::MinimalWithCompletionGate,
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Blocked);
    assert_eq!(report.steps, 4);
    assert_eq!(report.tools, 3);
    assert!(report.verified_checks.is_empty());
    assert_eq!(
        report.missing_checks[0].reason,
        completion::MissingReason::Failed
    );
    assert_eq!(ledger.history[2].result.status, ToolStatus::Error);
}

#[tokio::test]
async fn unproven_named_test_and_after_write_checks_remain_required() {
    let mut named = task();
    named.acceptance_criteria[0].kind = Some(AcceptanceKind::CargoTest {
        name: "tests::required".into(),
    });
    let mut after_write = task();
    after_write.acceptance_criteria[0].after_write = Some("tests.rs".into());
    for (case, results, reason) in [
        (
            named,
            VecDeque::from([ToolStatus::Ok]),
            completion::MissingReason::EvidenceUnavailable,
        ),
        (
            after_write,
            VecDeque::new(),
            completion::MissingReason::NotRun,
        ),
    ] {
        let (report, _, _, _) = attempt(
            case,
            [done(), done()],
            results,
            Budget::default(),
            RunLoop::MinimalWithCompletionGate,
        )
        .await;
        assert_eq!(report.outcome, RunOutcome::Blocked);
        assert_eq!(report.missing_checks[0].reason, reason);
    }
}

#[tokio::test]
async fn closeout_obeys_tool_budgets_and_existing_approval_or_uncertainty_outcomes() {
    for (results, tools, expected) in [
        (VecDeque::new(), 0, RunOutcome::BudgetExhausted),
        (
            [ToolStatus::NeedsApproval].into(),
            1,
            RunOutcome::NeedsInput,
        ),
        ([ToolStatus::Uncertain].into(), 1, RunOutcome::Blocked),
    ] {
        let (report, model, _, _) = attempt(
            task(),
            [done()],
            results,
            Budget {
                tools,
                ..Budget::default()
            },
            RunLoop::MinimalWithCompletionGate,
        )
        .await;
        assert_eq!(report.outcome, expected);
        assert_eq!(model.requests.len(), 1);
        assert_eq!(report.missing_criteria, ["check-1"]);
    }
}
