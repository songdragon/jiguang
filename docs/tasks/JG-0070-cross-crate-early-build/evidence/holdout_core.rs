use jiguang_core::{
    completion::{CheckAssessment, MissingReason, assess_check, gaps},
    ports::{Effect, Snapshot, ToolCall, ToolExchange, ToolIntent, ToolResult, ToolStatus, VerificationEvidence},
    task::{AcceptanceCriterion, Task},
};

fn snapshot(fingerprint: &str) -> Snapshot {
    Snapshot {
        fingerprint: fingerprint.into(),
        head: Some("initial-head".into()),
    }
}

fn task() -> Task {
    Task {
        id: "held-out-task".into(),
        revision: 2,
        goal: "Retain current verifier receipts".into(),
        constraints: vec![],
        allowed_commands: vec![],
        acceptance_criteria: vec![
            AcceptanceCriterion {
                id: "style".into(),
                requirement: "Style".into(),
                argv: vec!["true".into(), "--style".into()],
            },
            AcceptanceCriterion {
                id: "behavior".into(),
                requirement: "Behavior".into(),
                argv: vec!["true".into(), "--mode".into()],
            },
        ],
    }
}

fn evidence(code: i32, revision: u64, command: Vec<String>) -> ToolExchange {
    let criterion_id = "behavior".to_string();
    let mut result = ToolResult::new(
        if code == 0 { ToolStatus::Ok } else { ToolStatus::Error },
        "External check",
    );
    result.verification_evidence = Some(Box::new(VerificationEvidence {
        task_revision: revision,
        criterion_id: criterion_id.clone(),
        argv: command,
        exit_code: Some(code),
        before: snapshot("A"),
        after: Some(snapshot("A")),
        legacy: false,
    }));
    ToolExchange {
        intent: ToolIntent {
            execution_id: "held-out-exchange".into(),
            batch_id: None,
            call: ToolCall::Verify { criterion_id },
            effect: Effect::Command,
            replay: None,
        },
        result,
    }
}

#[test]
fn selects_last_applicable_receipt_and_agrees_with_completion() {
    let task = task();
    let at_verification = snapshot("A");
    let other_snapshot = snapshot("B");
    let command = task.acceptance_criteria[1].argv.clone();
    let passed = evidence(0, task.revision, command.clone());
    let mut skipped = evidence(19, task.revision, command.clone());
    skipped.result.status = ToolStatus::Skipped;
    let Some(CheckAssessment::Verified { check }) =
        assess_check(&task, &[passed.clone(), skipped], &at_verification, "behavior")
    else {
        panic!("a skipped attempt must leave the verified check current");
    };
    assert_eq!(check.criterion_id, "behavior");
    assert_eq!(check.argv, command);
    assert_eq!(check.evidence.unwrap().before, at_verification);

    let alternate_command = vec!["false".into()];
    for (entry, current, expected) in [
        (evidence(19, 2, command.clone()), &at_verification, MissingReason::Failed),
        (evidence(0, 1, command.clone()), &at_verification, MissingReason::TaskRevised),
        (evidence(0, 2, alternate_command), &at_verification, MissingReason::CommandMismatch),
        (passed.clone(), &other_snapshot, MissingReason::WorkspaceChanged),
    ] {
        let history = [passed.clone(), entry];
        let Some(CheckAssessment::Missing { check }) = assess_check(&task, &history, current, "behavior")
        else {
            panic!("expected a missing check");
        };
        assert_eq!(check.reason, expected);
        let same = gaps(&task, &history, current).into_iter().find(|row| row.criterion_id == "behavior");
        assert_eq!(same.unwrap().reason, expected);
    }
}
