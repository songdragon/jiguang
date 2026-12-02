use jiguang_core::{
    completion::{CheckAssessment, MissingReason, assess_check},
    ports::Snapshot,
    task::{AcceptanceCriterion, Task},
};

#[test]
fn checks_are_selected_by_exact_registered_id() {
    let task = Task {
        id: "public".into(),
        revision: 1,
        goal: "Query a check".into(),
        constraints: vec![],
        allowed_commands: vec![],
        acceptance_criteria: ["Linux", "linux"]
            .into_iter()
            .map(|id| AcceptanceCriterion {
                id: id.into(),
                requirement: id.into(),
                argv: vec!["true".into()],
            })
            .collect(),
    };
    let snapshot = Snapshot {
        fingerprint: "public".into(),
        head: None,
    };
    let Some(CheckAssessment::Missing { check }) = assess_check(&task, &[], &snapshot, "linux")
    else {
        panic!("expected the selected missing check");
    };
    assert_eq!(check.criterion_id, "linux");
    assert_eq!(check.reason, MissingReason::NotRun);
    assert!(assess_check(&task, &[], &snapshot, "LINUX").is_none());
    let json = serde_json::to_value(CheckAssessment::Missing { check }).unwrap();
    assert_eq!(json["state"], "missing");
    assert_eq!(json["check"]["reason"], "not_run");
    let repr: CheckAssessment = serde_json::from_value(json).unwrap();
    assert!(matches!(repr, CheckAssessment::Missing { .. }));
}
