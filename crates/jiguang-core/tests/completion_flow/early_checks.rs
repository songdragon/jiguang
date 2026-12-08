use super::*;

fn with_trigger() -> Task {
    let mut task = task();
    task.acceptance_criteria[0].after_write = Some("tests/regression.rs".into());
    task
}

fn write(path: &str, before: &str, after: &str) -> ToolCall {
    ToolCall::WriteFile {
        path: path.into(),
        contents: after.into(),
        expected_sha256: Some(before.into()),
    }
}

fn regression_write() -> ToolCall {
    write("tests/regression.rs", "old", "next")
}

fn call_batch(calls: impl IntoIterator<Item = ToolCall>) -> ModelTurn {
    ModelTurn::ToolBatch {
        calls: calls
            .into_iter()
            .map(|call| ToolRequest {
                call,
                provider_call: None,
            })
            .collect(),
    }
}

#[tokio::test]
async fn reproduced_baseline_failure_keeps_the_native_read_result() {
    let (report, model) = replay(
        task(),
        [
            batch([native_verify("baseline"), native_read("source")]),
            done(),
        ],
        [ToolStatus::Error, ToolStatus::Ok],
        2,
    )
    .await;
    assert_ne!(report.outcome, RunOutcome::Completed);
    assert_eq!(report.tools, 2);
    let items = model.requests[1]["items"].as_array().unwrap();
    let result = |id| {
        &items
            .iter()
            .find(|item| item["kind"] == "tool_result" && item["value"]["call_id"] == id)
            .unwrap()["value"]["result"]
    };
    assert_eq!(result("baseline")["verification_evidence"]["exit_code"], 1);
    assert_eq!(result("source")["status"], "ok");
}

#[tokio::test]
async fn failed_verification_stops_a_mixed_batch_or_a_probe_of_changed_source() {
    let check = || ToolCall::Verify {
        criterion_id: "check-1".into(),
    };
    let read = || ToolCall::Search {
        query: "fixture".into(),
        path: None,
    };
    let write = || write("src/lib.rs", "old", "new");
    let stop = ModelTurn::NeedsInput {
        message: "stop".into(),
    };
    for (turns, executed) in [
        (
            vec![call_batch([check(), read(), write()]), stop.clone()],
            vec![ToolStatus::Error],
        ),
        (
            vec![
                ModelTurn::tool(write()),
                call_batch([check(), read()]),
                stop,
            ],
            vec![ToolStatus::Ok, ToolStatus::Error],
        ),
    ] {
        let expected = executed.len() as u64;
        let (report, _, ledger) = replay_with(
            task(),
            turns,
            executed,
            Budget::default(),
            &CancellationToken::new(),
            |_| {},
        )
        .await;
        assert_eq!(report.outcome, RunOutcome::NeedsInput);
        assert_eq!(report.tools, expected);
        assert_eq!(
            ledger.history.last().unwrap().result.status,
            ToolStatus::Skipped
        );
    }
}

#[tokio::test]
async fn overlarge_discovery_batch_preserves_tools_for_the_regression_and_check() {
    let probe = |query: &str| ToolCall::Search {
        query: query.into(),
        path: None,
    };
    let (report, model, ledger) = replay_with(
        with_trigger(),
        [
            call_batch([probe("one"), probe("two"), probe("three")]),
            ModelTurn::tool(ToolCall::ReadFile {
                path: "src/lib.rs".into(),
                start_line: Some(10),
                end_line: Some(14),
            }),
            ModelTurn::tool(regression_write()),
            done(),
        ],
        [ToolStatus::Ok, ToolStatus::Ok, ToolStatus::Ok],
        Budget {
            tools: 4,
            ..Budget::default()
        },
        &CancellationToken::new(),
        |_| {},
    )
    .await;
    let first = model.requests[0].to_string();
    assert!(first.contains("Reserve 2 tool calls"));
    assert!(first.contains("tests/regression.rs"));
    let retry = model.requests[1].to_string();
    assert!(retry.contains("This discovery-only batch consumes tool slots reserved for delivery"));
    let remaining = model.requests[2].to_string();
    assert!(remaining.contains("Limit each discovery-only batch to 1"));
    assert_eq!(report.outcome, RunOutcome::Completed);
    assert_eq!(report.tools, 3);
    let executed: Vec<_> = ledger
        .history
        .iter()
        .filter(|entry| !matches!(entry.intent.call, ToolCall::RejectedCall { .. }))
        .collect();
    assert_eq!(executed.len(), 3);
    assert!(matches!(executed[0].intent.call, ToolCall::ReadFile { .. }));
    assert!(matches!(
        executed[1].intent.call,
        ToolCall::WriteFile { .. }
    ));
    assert!(matches!(executed[2].intent.call, ToolCall::Verify { .. }));
}

#[tokio::test]
async fn failure_from_early_check_reaches_the_next_prompt_and_final_check_can_pass() {
    let (report, model, ledger) = replay_with(
        with_trigger(),
        [
            call_batch([regression_write(), write("src/lib.rs", "old", "next")]),
            ModelTurn::tool(write("tests/regression.rs", "next", "fixed")),
            verify(),
            done(),
        ],
        [
            ToolStatus::Ok,
            ToolStatus::Ok,
            ToolStatus::Error,
            ToolStatus::Ok,
            ToolStatus::Ok,
        ],
        Budget::default(),
        &CancellationToken::new(),
        |_| {},
    )
    .await;
    let failed = &ledger.history[2];
    assert!(matches!(failed.intent.call, ToolCall::Verify { .. }));
    assert_eq!(failed.result.status, ToolStatus::Error);
    assert_eq!(model.requests.len(), 4);
    assert!(
        model.requests[1]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["kind"] == "observation"
                    && item["value"]["result"]["verification_evidence"]["exit_code"] == 1
            })
    );
    assert_eq!(report.outcome, RunOutcome::Completed);
    assert_eq!(
        report.verified_checks[0].evidence.as_ref().unwrap().after,
        report.workspace_snapshot
    );
}

#[tokio::test]
async fn a_failed_triggered_closeout_is_visible_before_the_next_repair() {
    let (report, model, ledger) = replay_with(
        with_trigger(),
        [
            ModelTurn::tool(regression_write()),
            ModelTurn::tool(write("src/lib.rs", "old", "next")),
            done(),
            ModelTurn::tool(write("src/lib.rs", "next", "fixed")),
            done(),
        ],
        [
            ToolStatus::Ok,
            ToolStatus::Error,
            ToolStatus::Ok,
            ToolStatus::Error,
            ToolStatus::Ok,
            ToolStatus::Ok,
        ],
        Budget::default(),
        &CancellationToken::new(),
        |_| {},
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Completed);
    let failed = &ledger.history[3]
        .result
        .verification_evidence
        .as_ref()
        .unwrap()
        .before;
    let repair_request = &model.requests[3];
    assert!(
        repair_request
            .to_string()
            .contains("Use current failure evidence to repair")
    );
    assert!(
        repair_request["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                let proof = &item["value"]["result"]["verification_evidence"];
                proof["before"]["fingerprint"] == failed.fingerprint && proof["exit_code"] == 1
            })
    );
    assert_eq!(
        report.verified_checks[0].evidence.as_ref().unwrap().after,
        report.workspace_snapshot
    );
}

#[tokio::test]
async fn early_check_ignores_wrong_path_noop_failed_write_or_last_tool_slot() {
    let stopped = ModelTurn::NeedsInput {
        message: "done".into(),
    };
    for (call, status, tools) in [
        (write("other.rs", "old", "next"), ToolStatus::Ok, 4),
        (
            write("tests/regression.rs", "same", "same"),
            ToolStatus::Ok,
            4,
        ),
        (regression_write(), ToolStatus::Error, 4),
        (regression_write(), ToolStatus::Ok, 2),
    ] {
        let (report, _, ledger) = replay_with(
            with_trigger(),
            [ModelTurn::tool(call), stopped.clone()],
            [status],
            Budget {
                tools,
                ..Budget::default()
            },
            &CancellationToken::new(),
            |_| {},
        )
        .await;
        assert_eq!(report.outcome, RunOutcome::NeedsInput);
        assert_eq!(ledger.history.len(), 1);
    }
}

#[tokio::test]
async fn a_verify_already_in_the_batch_does_not_trigger_again() {
    let (report, _, ledger) = replay_with(
        with_trigger(),
        [
            call_batch([
                regression_write(),
                ToolCall::Verify {
                    criterion_id: "check-1".into(),
                },
            ]),
            done(),
        ],
        [ToolStatus::Ok, ToolStatus::Ok],
        Budget::default(),
        &CancellationToken::new(),
        |_| {},
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Completed);
    assert_eq!(ledger.history.len(), 2);
}

#[tokio::test]
async fn a_stale_pass_requires_a_current_check_and_a_tool_slot() {
    for (tools, outcome) in [(3, RunOutcome::Blocked), (4, RunOutcome::Completed)] {
        let (report, _, ledger) = replay_with(
            with_trigger(),
            [
                ModelTurn::tool(regression_write()),
                ModelTurn::tool(write("src/lib.rs", "old", "next")),
                done(),
                done(),
                done(),
            ],
            [ToolStatus::Ok; 4],
            Budget {
                tools,
                ..Budget::default()
            },
            &CancellationToken::new(),
            |_| {},
        )
        .await;
        assert_eq!(report.outcome, outcome);
        assert_eq!(report.tools, tools);
        if outcome == RunOutcome::Completed {
            let current = report.verified_checks[0].evidence.as_ref().unwrap();
            let earlier = ledger.history[1]
                .result
                .verification_evidence
                .as_ref()
                .unwrap();
            assert_ne!(current.before, earlier.before);
            assert_eq!(current.after, report.workspace_snapshot);
        } else {
            assert_eq!(
                report.missing_checks[0].reason,
                completion::MissingReason::WorkspaceChanged
            );
        }
    }
}

#[tokio::test]
async fn resume_runs_a_deferred_check_once_before_asking_the_model() {
    let mut store = MemoryStore::default();
    let mut ledger = Ledger::create(&mut store, with_trigger(), None).unwrap();
    let mut tools = Fixture {
        generation: 0,
        results: [ToolStatus::Ok, ToolStatus::Ok].into(),
    };
    let work = WorkControl::default();
    let plans = [
        (
            ModelTurn::tool(regression_write()),
            1,
            1,
            RunOutcome::BudgetExhausted,
            1,
        ),
        (done(), 3, 2, RunOutcome::Completed, 1),
        (done(), 3, 2, RunOutcome::Completed, 0),
    ];
    for (index, (turn, steps, tool_limit, outcome, tool_count)) in plans.into_iter().enumerate() {
        ledger = Ledger::replay(store.read(&ledger.task.id, 0).unwrap()).unwrap();
        let mut run = fixture_run(
            tools.current_snapshot(),
            Budget {
                steps,
                tools: tool_limit,
                ..Budget::default()
            },
        );
        run.id = format!("run-{index}");
        run.resumed_from = ledger.run.as_ref().map(|previous| previous.id.clone());
        let mut model = RecordingModel {
            turns: [turn].into(),
            requests: Vec::new(),
        };
        let report = run_task(
            &mut ledger,
            &mut store,
            run,
            &mut model,
            &mut tools,
            RunControl {
                work: &work,
                on_event: |_: &Envelope| {},
                on_text: |_: &str| {},
            },
        )
        .await
        .unwrap();
        assert_eq!((report.outcome, report.tools), (outcome, tool_count));
        assert_eq!(model.requests.len(), 1);
    }
    assert!(matches!(
        ledger.history[1].intent.call,
        ToolCall::Verify { .. }
    ));
    assert_eq!(ledger.history.len(), 2);
}
