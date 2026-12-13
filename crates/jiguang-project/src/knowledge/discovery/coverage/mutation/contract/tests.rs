use super::*;
mod language_cases;

fn entry(ty: &str, result: &str) -> Entry {
    Entry {
        file: "src/lib.rs".into(),
        symbol: "accept".into(),
        signature: format!("accept(x:{ty})->{result}"),
        parameters: vec![("x".into(), ty.into())],
        result: result.into(),
        calls: BTreeSet::from(["accept".into()]),
        existing: vec![],
    }
}
fn contract(ty: &str, requirement: &str, decision: &str) -> Contract {
    let entry = entry(ty, "bool");
    let confirmed = BTreeSet::new();
    let mut scan = rules::Scanner {
        entry: Some(&entry),
        scope: "test",
        confirmed: &confirmed,
        facts: vec![],
    };
    scan.scan("requirement", requirement, true).unwrap();
    scan.scan("decision", decision, true).unwrap();
    let facts = scan.facts;
    Contract {
        entry: Some(entry),
        interpretation: Default::default(),
        facts,
        proof: None,
        related_tests: vec![],
        missing_references: vec![],
        callers: vec![],
        survivors: 1,
        confirmed,
        dependencies: BTreeMap::new(),
    }
}
fn case(arg: Value, expect: Value) -> Insertion {
    Insertion {
        case: replay::Case {
            call: "accept".into(),
            args: vec![arg],
            expect,
            fixture: None,
        },
        text: "insertion".into(),
        added_lines: 1,
        assertion: 2,
    }
}

#[test]
fn never_extrapolate_from_one_accepted_example_or_an_unrelated_entry() {
    let mut c = contract("i8", "Acceptance: accept(1) == true", "guard input");
    let yes = case(json!(1), json!(true));
    assert_eq!(c.assess(&yes).decision, Decision::Supported);
    assert_eq!(
        c.assess(&case(json!(1), json!(false))).decision,
        Decision::Rejected
    );
    for value in [json!(0), json!(-1), json!(128), json!(1.0), json!("1")] {
        assert_eq!(
            c.assess(&case(value, json!(true))).decision,
            Decision::Suggestion
        );
    }
    c.entry.as_mut().unwrap().existing.push(vec![json!(1)]);
    assert!(!c.assess(&yes).probe);
    c.entry = None;
    assert_eq!(c.assess(&yes).scope, "unresolved");
}

#[test]
fn competing_rules_and_non_contract_examples_are_never_grants() {
    let zero = case(json!(0), json!(true));
    let c = contract(
        "i8",
        "验收例：accept(0) == true",
        "Acceptance: accept(0) == false",
    );
    let r = c.assess(&zero);
    assert_eq!(r.expected, "conflict");
    assert!(!r.probe);
    assert_eq!(r.evidence.len(), 2);
    for text in [
        "Wrong: Acceptance: accept(0) == true",
        "Acceptance: accept(0) == true // false",
        "Counterexample\nAcceptance: accept(0) == true",
        "Acceptance: other(0) == true",
        "Acceptance: accept(1-1) == true",
        "Acceptance: accept(0) == true when enabled",
    ] {
        let c = contract("i8", text, "no trusted oracle");
        assert_eq!(c.assess(&zero).decision, Decision::Suggestion, "{text}");
    }
}

#[test]
fn suspected_zero_and_proven_zero_have_different_diagnostics() {
    let mut c = contract("i8", "变化量非零。零的结果未规定。", "otherwise unknown");
    let zero = case(json!(0), json!(true));
    let weak = c.assess(&zero);
    assert_eq!(weak.input, "suspected_outside");
    assert!(!weak.probe);
    c.facts[0].authority = Authority::Confirmed;
    assert_eq!(c.assess(&zero).decision, Decision::Rejected);
    assert_eq!(
        c.assess(&case(json!(-1), json!(false))).decision,
        Decision::Suggestion
    );
}

#[test]
fn only_reviewed_rules_apply_and_units_are_preserved() {
    let mut c = contract(
        "&str",
        "Up to and including eight UTF-8 bytes",
        "Only the label",
    );
    let bytes = case(json!("牛牛牛"), json!(false));
    assert_eq!(c.assess(&bytes).decision, Decision::Suggestion);
    c.facts[0].authority = Authority::Confirmed;
    assert_eq!(c.assess(&bytes).decision, Decision::Supported);
    assert_eq!(
        c.assess(&case(json!("牛牛12"), json!(true))).decision,
        Decision::Supported
    );
    let mut chars = contract("&str", "At most 8 characters", "encoding unknown");
    chars.facts[0].authority = Authority::Confirmed;
    assert_eq!(chars.assess(&bytes).decision, Decision::Suggestion);
}

#[test]
fn a_reviewed_table_is_bound_to_source_scope_columns_and_unit() {
    let entry = entry("i8", "bool");
    let rows = "| x (cents) | expect |\n| --- | --- |\n| 1 | true |\n| -1 | false |";
    let scan = |text: &str, scope: &str, confirmed: &BTreeSet<String>| {
        let mut scan = rules::Scanner {
            scope,
            entry: Some(&entry),
            confirmed,
            facts: vec![],
        };
        scan.scan("policy.md", text, false).unwrap();
        scan.facts
    };
    let first = scan(rows, "a", &BTreeSet::new());
    let ids = BTreeSet::from([first[0].id.clone()]);
    let ok = scan(rows, "a", &ids);
    assert_eq!(ok[0].authority, Authority::Confirmed);
    assert_eq!(ok[0].rule.matches(&[json!(-1)]), [json!(false)]);
    assert!(!scan(rows, "b", &ids)[0].trusted());
    assert!(!scan(&rows.replace("cents", "dollars"), "a", &ids)[0].trusted());
    for invalid in [
        rows.replace("x (cents)", "other"),
        rows.replace("-1 | false", "-1"),
        rows.replace("-1", "-129"),
    ] {
        assert!(scan(&invalid, "a", &ids).is_empty());
    }
}

#[test]
fn a_necessary_condition_never_becomes_sufficient() {
    let mut c = contract("bool", "Accept only if x is true", "other conditions apply");
    c.facts[0].authority = Authority::Confirmed;
    assert_eq!(
        c.assess(&case(json!(false), json!(false))).decision,
        Decision::Supported
    );
    assert_eq!(
        c.assess(&case(json!(true), json!(true))).decision,
        Decision::Suggestion
    );
}

#[test]
fn a_bad_fixture_cannot_become_an_error_oracle() {
    let c = contract("i8", "Acceptance: accept(1) == true", "rule");
    let mut candidate = case(json!(1), json!(true));
    candidate.case.fixture = Some(
        serde_json::from_value(json!({"field":"bad","method":"check","value":false})).unwrap(),
    );
    assert!(!c.assess(&candidate).probe);
    assert_eq!(c.assess(&candidate).decision, Decision::Suggestion);
}

#[test]
fn private_evidence_and_generated_examples_are_not_prompt_oracles() {
    let mut c = contract("i8", "positive", "Check the input");
    let mut scanner = rules::Scanner {
        scope: "unit",
        entry: c.entry.as_ref(),
        confirmed: &c.confirmed,
        facts: vec![],
    };
    scanner
        .scan("private.md", "Acceptance: accept(5) == true", false)
        .unwrap();
    c.facts.extend(scanner.facts);
    let five = case(json!(5), json!(true));
    assert_eq!(c.assess(&five).decision, Decision::Suggestion);
    c.facts[2].authority = Authority::Confirmed;
    assert_eq!(c.assess(&five).decision, Decision::Supported);
    assert_eq!(c.prompt()["rules"], json!([]));
    c.missing_references.push("policy.md".into());
    assert_eq!(c.assess(&five).decision, Decision::Suggestion);
}

#[test]
fn structural_and_caller_constraints_do_not_supply_an_expected_value() {
    let mut c = contract("i8", "See implementation", "caller checks x != 0");
    c.callers.push("api.rs:12#parse".into());
    assert_eq!(c.assess(&case(json!(0), json!(true))).input, "unknown");
    assert!(!entry("NonZeroI8", "bool").accepts(&[json!(0)], &json!(true)));
    let mut c = contract("i8", "Accept values at least 7", "all values are supported");
    c.facts[0].authority = Authority::Confirmed;
    assert_eq!(
        c.assess(&case(json!(7), json!(true))).decision,
        Decision::Supported
    );
    assert_eq!(
        c.assess(&case(json!(6), json!(true))).decision,
        Decision::Rejected
    );
}
