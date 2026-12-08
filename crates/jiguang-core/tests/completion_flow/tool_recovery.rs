use super::*;
use jiguang_core::{
    run::{RunLoop, run_task_with_loop},
    tool_validation::DiagnosticCode,
};

fn invalid_range(id: &str) -> ModelTurn {
    let ModelTurn::Tool(mut request) = native_read(id) else {
        unreachable!();
    };
    let ToolCall::ReadFile {
        start_line,
        end_line,
        ..
    } = &mut request.call
    else {
        unreachable!();
    };
    *start_line = Some(90);
    *end_line = Some(75);
    request.provider_call.as_mut().unwrap().arguments =
        r#"{"path":"fixture.rs","start_line":90,"end_line":75}"#.into();
    ModelTurn::Tool(request)
}

#[tokio::test]
async fn both_loops_settle_every_member_of_a_rejected_batch_and_recover() {
    for run_loop in [RunLoop::Jiguang, RunLoop::Minimal] {
        let mut store = MemoryStore::default();
        let mut ledger = Ledger::create(&mut store, task(), None).unwrap();
        let mut tools = Fixture {
            generation: 0,
            results: [ToolStatus::Ok].into(),
        };
        let run = fixture_run(tools.current_snapshot(), Budget::default());
        let mut model = RecordingModel {
            turns: [
                batch([native_verify("skipped"), invalid_range("bad")]),
                native_verify("fixed"),
                done(),
            ]
            .into(),
            requests: Vec::new(),
        };
        let report = run_task_with_loop(
            &mut ledger,
            &mut store,
            run,
            &mut model,
            &mut tools,
            RunControl {
                work: &WorkControl {
                    cancel: CancellationToken::new(),
                    deadline: None,
                },
                on_event: |_: &Envelope| {},
                on_text: |_: &str| {},
            },
            run_loop,
        )
        .await
        .unwrap();
        assert_eq!(report.outcome, RunOutcome::Completed);
        assert_eq!(report.tools, 1);
        assert_eq!(ledger.history[0].result.status, ToolStatus::Skipped);
        assert_eq!(
            ledger.history[1].result.diagnostics[0].code,
            DiagnosticCode::InvalidRange
        );
        assert_eq!(ledger.history[1].result.diagnostics[0].field, "end_line");
        let second = model.requests[1]["items"].as_array().unwrap();
        let results: Vec<_> = second
            .iter()
            .filter(|item| item["kind"] == "tool_result")
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["value"]["call_id"], "skipped");
        assert_eq!(results[1]["value"]["call_id"], "bad");
        assert_eq!(
            results[1]["value"]["result"]["diagnostics"][0]["field"],
            "end_line"
        );
        assert!(
            store
                .0
                .iter()
                .any(|event| matches!(&event.event, Event::ModelFinished {
            error: None, tool_rejection: Some(rejection), ..
        } if rejection.batch.calls.len() == 2))
        );
        let serialized = serde_json::to_vec(&store.0).unwrap();
        let restored = Ledger::replay(serde_json::from_slice(&serialized).unwrap()).unwrap();
        assert_eq!(restored.history, ledger.history);
        assert!(restored.pending_batch.is_none() && restored.pending.is_none());
    }
}

#[tokio::test]
async fn restart_does_not_clear_stalled_argument_recovery() {
    let mut store = MemoryStore::default();
    let mut ledger = Ledger::create(&mut store, task(), None).unwrap();
    let mut tools = Fixture {
        generation: 0,
        results: [ToolStatus::Ok].into(),
    };
    let run = fixture_run(tools.current_snapshot(), Budget::default());
    let unrelated = ModelTurn::tool(ToolCall::ReadFile {
        path: "different.rs".into(),
        start_line: None,
        end_line: None,
    });
    let mut model = RecordingModel {
        turns: [
            invalid_range("one"),
            invalid_range("two"),
            unrelated,
            ModelTurn::NeedsInput {
                message: "Pause.".into(),
            },
        ]
        .into(),
        requests: Vec::new(),
    };
    let cancel = CancellationToken::new();
    let first = run_task(
        &mut ledger,
        &mut store,
        run.clone(),
        &mut model,
        &mut tools,
        RunControl {
            work: &WorkControl {
                cancel: cancel.clone(),
                deadline: None,
            },
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    assert_eq!(first.outcome, RunOutcome::NeedsInput);
    ledger = Ledger::replay(store.0.clone()).unwrap();
    let resume = Run {
        id: "two".into(),
        resumed_from: Some(run.id.clone()),
        ..run
    };
    let mut model = RecordingModel {
        turns: [invalid_range("three"), invalid_range("never")].into(),
        requests: Vec::new(),
    };
    let second = run_task(
        &mut ledger,
        &mut store,
        resume,
        &mut model,
        &mut tools,
        RunControl {
            work: &WorkControl {
                cancel: cancel.clone(),
                deadline: None,
            },
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    assert_eq!(second.outcome, RunOutcome::ProgressStalled);
    assert_eq!(second.tools, 0);
    assert_eq!(model.requests.len(), 1);
    assert!(model.requests[0].to_string().contains("end_line"));
}
