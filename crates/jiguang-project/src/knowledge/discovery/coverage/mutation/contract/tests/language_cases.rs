use super::*;

#[derive(serde::Deserialize)]
struct Question {
    id: String,
    requirement: String,
    decision: String,
    symbol: String,
    parameters: Vec<(String, String)>,
    result: String,
    args: Vec<Value>,
}

impl Question {
    fn contract(&self, current: bool, external: bool, confirmed: BTreeSet<String>) -> Contract {
        let b: Behavior = serde_json::from_value(json!({
            "id":"offline", "requirement":self.requirement, "decision":self.decision,
            "paths":["src/lib.rs"], "argv":["cargo","test"]
        }))
        .unwrap();
        let mut c = contract("bool", "", "");
        let e = c.entry.as_mut().unwrap();
        e.symbol.clone_from(&self.symbol);
        e.calls = BTreeSet::from([self.symbol.clone()]);
        e.signature = format!("{}({:?})->{}", self.symbol, self.parameters, self.result);
        e.parameters.clone_from(&self.parameters);
        e.result.clone_from(&self.result);
        let mut scan = rules::Scanner {
            entry: Some(e),
            confirmed: &confirmed,
            scope: "test",
            facts: vec![],
        };
        scan.scan("requirement", &b.requirement, true).unwrap();
        scan.scan("decision", &b.decision, true).unwrap();
        c.facts = scan.facts;
        c.interpretation =
            language::Interpretation::read(&b, Some(e), &c.facts, current, &confirmed, external)
                .unwrap();
        c.confirmed = confirmed;
        c
    }

    fn assess(&self, c: &Contract, expect: Value) -> Assessment {
        let mut insert = case(Value::Null, expect);
        insert.case.call.clone_from(&self.symbol);
        insert.case.args.clone_from(&self.args);
        c.assess(&insert)
    }

    fn candidate(&self) -> Contract {
        self.contract(true, false, BTreeSet::new())
    }

    // No labels, implementation, file I/O or mutant are available to this step.
    fn predict(&self) -> Value {
        let c = self.candidate();
        let d = c
            .interpretation
            .derive(c.entry.as_ref().unwrap(), &self.args);
        let answer = d.as_ref().and_then(|p| p.value.clone());
        let proposals = match answer.as_ref().and_then(Value::as_i64) {
            Some(n) => vec![json!(n), json!(n ^ 1)],
            None if self.result == "bool" => vec![json!(false), json!(true)],
            None => vec![json!(0), json!(1)],
        };
        let mut grants = vec![];
        for value in proposals {
            let a = self.assess(&c, value.clone());
            assert_eq!(a.derivation, d);
            if a.decision == Decision::Supported {
                grants.push(value);
            }
        }
        json!({"id":self.id,"answer":answer,"grants":grants})
    }
}

// Run only via evals/contract_blind.py. The scorer never supplies the answer file.
#[test]
#[ignore = "requires a frozen question file"]
fn blind_contract_predictions() {
    let path = std::env::var("JG_BLIND_QUESTIONS").unwrap();
    let questions: Vec<Question> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let predictions = questions.iter().map(Question::predict).collect::<Vec<_>>();
    println!("PREDICTIONS {}", json!(predictions));
}

// Same production strengthen path, test-only policy and ScriptedModel. The
// parent creates a disposable repository per proposal and verifies the diff.
#[tokio::test]
#[ignore = "invoked by evals/contract_compare.py in a temporary Git repository"]
async fn offline_candidate_apply() {
    use jiguang_core::model::ModelBinding;
    use jiguang_platform::providers::fake::ScriptedModel;
    let env = |key| std::env::var(key).unwrap();
    let home = PathBuf::from(env("JG_TRIAL_HOME")).canonicalize().unwrap();
    let work = WorkControl::default();
    let ws = Workspace::discover(&home.join("repo"), Some(&home.join("state")), &work).unwrap();
    assert_eq!(ws.root, home.join("repo"));
    let project = Project::open(&ws).unwrap();
    let behavior = env("JG_BEHAVIOR");
    let site = env("JG_SITE");
    let request = crate::Strengthen {
        behavior: &behavior,
        site: &site,
        attempts: 1,
        apply: env("JG_APPLY") == "yes",
    };
    let report = project
        .strengthen(request, &work, |run| {
            let ModelBinding::Fake { script } = &run.model else {
                panic!("Fake only")
            };
            let path = Path::new(script);
            assert_eq!(path.canonicalize().unwrap(), home.join("script.json"));
            ScriptedModel::load(path)
        })
        .await
        .unwrap();
    println!("CANDIDATE {}", json!(report));
}

fn question(
    req: &str,
    symbol: &str,
    params: &[(&str, &str)],
    args: Value,
    result: &str,
) -> Question {
    Question {
        id: "counterexample".into(),
        requirement: req.into(),
        decision: "Boundary test".into(),
        symbol: symbol.into(),
        parameters: params
            .iter()
            .map(|(p, t)| (p.to_string(), t.to_string()))
            .collect(),
        result: result.into(),
        args: args.as_array().unwrap().clone(),
    }
}

fn outcome(q: &Question) -> Value {
    let p = q.predict();
    let expected = &p["answer"];
    assert_eq!(
        p["grants"],
        if expected.is_null() {
            json!([])
        } else {
            json!([expected])
        },
        "{}",
        q.requirement
    );
    expected.clone()
}

#[test]
fn bytes_are_neither_characters_nor_a_rejection_oracle() {
    let mut q = question(
        "A title is accepted up to and including eight UTF-8 bytes.",
        "fits_title",
        &[("title", "&str")],
        json!(["牛牛12"]),
        "bool",
    );
    assert_eq!(outcome(&q), true);
    q.args = vec![json!("牛牛牛")];
    assert_eq!(outcome(&q), Value::Null);
    q.args = vec![json!("牛牛12")];
    for text in [
        "A title is accepted under eight UTF-8 bytes.",
        "A title is accepted up to and including eight characters.",
        "旧版示例：标题不超过8个UTF-8字节即可接受。",
        "A title is accepted at most 8 UTF-8 bytes. Unless imported, except private records.",
        "A title is accepted at most 8 UTF-8 bytes. The actual maximum is six.",
        "A title is accepted at most 8 UTF-8 bytes. Not currently in effect.",
        "A title is accepted at most 8 UTF-8 bytes. See section 9.",
    ] {
        q.requirement = text.into();
        assert_eq!(outcome(&q), Value::Null, "{text}");
    }
    q.requirement = "标题的UTF-8编码长度不超过8字节时接受。".into();
    assert_eq!(outcome(&q), true);
    q.symbol = "rejects_title".into();
    assert_eq!(outcome(&q), Value::Null);
}

#[test]
fn polarity_implication_and_unparsed_exceptions() {
    let mut q = question(
        "Export is allowed only if verified.",
        "can_export",
        &[("verified", "bool")],
        json!([false]),
        "bool",
    );
    for (clause, no, yes) in [
        ("only if", json!(false), Value::Null),
        ("if", Value::Null, json!(true)),
        ("if and only if", json!(false), json!(true)),
    ] {
        q.requirement = format!("Export is allowed {clause} verified.");
        q.args[0] = json!(false);
        assert_eq!(outcome(&q), no);
        q.args[0] = json!(true);
        assert_eq!(outcome(&q), yes);
    }
    q.args[0] = json!(false);
    q.requirement = "Export is allowed only if verified.".into();
    for name in ["unsigned", "flag", "not_verified", "blocked", "approved"] {
        q.parameters[0].0 = name.into();
        assert!(outcome(&q).is_null());
    }
    q.parameters[0].0 = "verified".into();
    for extra in [
        " Unless exempt.",
        " Unless exempt, except after closing.",
        " 仅限老客户。",
    ] {
        q.requirement = format!("Export is allowed only if verified.{extra}");
        assert!(outcome(&q).is_null());
    }
    q.requirement = "Export is allowed only if verified.".into();
    for symbol in ["can_import", "blocked", "fits", "ready"] {
        q.symbol = symbol.into();
        assert!(outcome(&q).is_null(), "unbound action {symbol}");
    }
}

#[test]
fn action_requires_a_complete_subject_and_unambiguous_quantity_roles() {
    let mut q = question(
        "Dispatch is permitted only if the document is signed and the whole order is in stock. All u8 quantities, including zero, are supported.",
        "ready",
        &[("requested", "u8"), ("signed", "bool"), ("stock", "u8")],
        json!([0, false, 0]),
        "bool",
    );
    assert_eq!(outcome(&q), false);
    q.args = vec![json!(3), json!(true), json!(5)];
    assert!(outcome(&q).is_null());
    q.args = vec![json!(3), json!(false), json!(257)];
    assert!(outcome(&q).is_null());
    q.args[2] = json!(5);
    q.decision = "Emergency orders do not require signatures.".into();
    assert!(outcome(&q).is_null());
    q.decision = "Boundary".into();
    q.parameters[0].0 = "inventory".into();
    assert!(outcome(&q).is_null());
    q.parameters[0].0 = "requested".into();
    q.requirement = q.requirement.replace("signed", "paid");
    q.parameters[1].0 = "paid".into();
    assert!(outcome(&q).is_null());
}

#[test]
fn typed_adjustment_tracks_swaps_negative_deltas_and_overflow() {
    let mut q = question(
        "When undo, subtract step from score, otherwise add step to score.",
        "adjust_score",
        &[("step", "i8"), ("undo", "bool"), ("score", "i8")],
        json!([-4, true, 17]),
        "i8",
    );
    assert_eq!(outcome(&q), 21);
    q.requirement = "When undo, add step to score, otherwise subtract step from score.".into();
    assert_eq!(outcome(&q), 13);
    q.args[1] = json!(false);
    assert_eq!(outcome(&q), 21);
    q.args[2] = json!(127);
    assert!(outcome(&q).is_null());
    q.args[0] = json!(0);
    q.requirement = "Reverse the previous transaction when undo, otherwise add it.".into();
    assert!(outcome(&q).is_null());
    q.requirement = "Subtract the step when undo, otherwise add it. The result is signed.".into();
    q.parameters[2].0 = "other".into();
    assert!(outcome(&q).is_null());
}

#[test]
fn version_source_registration_and_revocation_limit_one_result() {
    let mut q = question(
        "A name is accepted at most 5 UTF-8 bytes.",
        "fits",
        &[("name", "&str")],
        json!(["box"]),
        "bool",
    );
    let c = q.candidate();
    assert_eq!(q.assess(&c, json!(true)).decision, Decision::Supported);
    let wrong = q.assess(&c, json!(false));
    assert_eq!(wrong.decision, Decision::Rejected);
    assert!(!wrong.probe);
    assert_eq!(wrong.derivation, q.assess(&c, json!(true)).derivation);
    let revoked = BTreeSet::from([c.interpretation.stop_key()]);
    for c in [
        q.contract(false, false, BTreeSet::new()),
        q.contract(true, true, BTreeSet::new()),
        q.contract(true, false, revoked),
    ] {
        let a = q.assess(&c, json!(true));
        assert!(!a.derivation.unwrap().active);
        assert_eq!(a.decision, Decision::Suggestion);
    }
    q.parameters[0].0 = "other".into();
    assert_ne!(c.interpretation.id, q.candidate().interpretation.id);
    q.parameters[0].0 = "name".into();
    q.requirement = "A name is accepted at most 6 UTF-8 bytes.".into();
    assert_ne!(c.interpretation.id, q.candidate().interpretation.id);
    let mut duplicate = q.candidate();
    duplicate
        .entry
        .as_mut()
        .unwrap()
        .existing
        .push(q.args.clone());
    assert!(!q.assess(&duplicate, json!(true)).probe);
}

#[test]
fn alternative_polarities_and_lexical_boundaries_cannot_be_guessed() {
    let q = question(
        "只有 ver ified 为真才允许 Export。",
        "can_export",
        &[("verified", "bool")],
        json!([false]),
        "bool",
    );
    assert!(outcome(&q).is_null());
    let q = question(
        "A name is accepted at most 8 UTF-8 bytes.",
        "can_name",
        &[("name", "&str")],
        json!(["ab"]),
        "bool",
    );
    assert!(outcome(&q).is_null());
}

#[test]
fn monetary_units_and_zero_discount_are_independent_and_scoped() {
    let mut q = question(
        "Free delivery starts at an order total of 100 cents after a discount. A discount cannot take the total below zero.",
        "free_shipping",
        &[("rebate", "u16"), ("amount", "u16")],
        json!([0, 100]),
        "bool",
    );
    let c = q.candidate();
    let premises = &c.interpretation.premises;
    assert_eq!(premises.len(), 2);
    let d = q.assess(&c, json!(true)).derivation.unwrap();
    assert_eq!(d.missing.len(), 2);
    assert!(d.value.is_none());
    let one = BTreeSet::from([premises[0].id.clone()]);
    let partial = q.contract(true, false, one);
    assert_eq!(
        q.assess(&partial, json!(true)).decision,
        Decision::Suggestion
    );
    let both = premises
        .iter()
        .map(|p| p.id.clone())
        .collect::<BTreeSet<_>>();
    let c = q.contract(true, false, both.clone());
    assert_eq!(q.assess(&c, json!(true)).decision, Decision::Supported);
    assert_eq!(q.assess(&c, json!(false)).decision, Decision::Rejected);
    q.args = vec![json!(20), json!(120)];
    assert_eq!(
        q.assess(&partial, json!(true)).decision,
        Decision::Supported
    );
    q.args = vec![json!(130), json!(120)];
    assert_eq!(
        q.assess(&partial, json!(false)).decision,
        Decision::Supported
    );
    q.requirement = q.requirement.replace("100 cents", "80 cents");
    let drift = q.contract(true, false, both);
    assert_eq!(
        q.assess(&drift, json!(false)).decision,
        Decision::Suggestion
    );
}

#[test]
fn customer_status_is_not_implied_by_purchase_history() {
    let mut q = question(
        "A returning tier-three customer receives a point for each purchase. All other tiers receive none.",
        "points",
        &[("tier", "u8"), ("purchases", "u16")],
        json!([3, 2]),
        "u8",
    );
    let c = q.candidate();
    assert_eq!(q.assess(&c, json!(2)).decision, Decision::Suggestion);
    let id = c.interpretation.premises[0].id.clone();
    let confirmed = BTreeSet::from([id.clone()]);
    let c = q.contract(true, false, confirmed.clone());
    assert_eq!(q.assess(&c, json!(2)).decision, Decision::Supported);
    q.args[1] = json!(500);
    assert_eq!(q.assess(&c, json!(244)).decision, Decision::Suggestion);
    q.args[1] = json!(2);
    q.requirement.push_str(" Corporate accounts earn double.");
    let external = q.contract(true, false, confirmed);
    assert!(!external.interpretation.confirmable(&id));
    assert_eq!(q.assess(&external, json!(2)).decision, Decision::Suggestion);
}

#[test]
fn conflicting_exact_evidence_cannot_be_overruled_by_a_derivation() {
    let q = question(
        "A message is accepted at most 9 UTF-8 bytes.",
        "valid_message",
        &[("message", "&str")],
        json!(["yes"]),
        "bool",
    );
    let mut c = q.candidate();
    let mut other = contract("&str", "Acceptance: accept(\"yes\") == false", "boundary");
    c.facts.push(other.facts.remove(0));
    for expected in [false, true] {
        let a = q.assess(&c, json!(expected));
        assert_eq!(a.decision, Decision::Suggestion);
        assert!(!a.probe);
        assert_eq!(a.expected, "conflict");
    }
}

#[test]
fn typed_byte_measures_preserve_interval_polarity_and_framing() {
    let mut q = question(
        "Reserve 1 byte for the terminator. A UTF-8 key passes if and only if its total is at most capacity bytes.",
        "valid_key",
        &[("capacity", "u16"), ("key", "&str")],
        json!([4, "树"]),
        "bool",
    );
    assert_eq!(outcome(&q), true);
    q.args[0] = json!(3);
    assert_eq!(outcome(&q), false);
    q.requirement = q.requirement.replace("its total is", "it occupies");
    assert!(outcome(&q).is_null());
    q.requirement = "Clip exactly when the UTF-8 key exceeds capacity bytes.".into();
    q.symbol = "needs_truncation".into();
    assert_eq!(outcome(&q), false);
    q.args[1] = json!("树x");
    assert_eq!(outcome(&q), true);
    for bad in [
        "Clip exactly when the key exceeds capacity bytes.",
        "Clip exactly when the UTF-8 key exceeds capacity bytes. Normalize first.",
        "Clip exactly when the UTF-8 display exceeds capacity bytes.",
        "Clip exactly when the UTF-8 key exceeds 4 bytes.",
    ] {
        q.requirement = bad.into();
        assert!(outcome(&q).is_null());
    }
    let mut q = question(
        "A key passes the raw UTF-8 length gate if and only if it occupies exactly 3 bytes.",
        "valid_key",
        &[("key", "&str")],
        json!(["树"]),
        "bool",
    );
    assert_eq!(outcome(&q), true);
    q.args[0] = json!("ab");
    assert_eq!(outcome(&q), false);
    q.requirement = "A UTF-8 key passes at least 3 bytes.".into();
    assert!(outcome(&q).is_null());
    q.requirement.push_str(" Reject all shorter ones.");
    assert_eq!(outcome(&q), false);
    q.requirement = q.requirement.replace("shorter", "longer");
    assert!(outcome(&q).is_null());
}

#[test]
fn permission_combines_predicates_without_strengthening_implications() {
    let mut q = question(
        "Deploy is permitted only if approved and not frozen.",
        "may_deploy",
        &[("frozen", "bool"), ("approved", "bool")],
        json!([false, true]),
        "bool",
    );
    assert!(outcome(&q).is_null());
    q.args[0] = json!(true);
    assert_eq!(outcome(&q), false);
    q.requirement = "Deploy is permitted if approved or frozen.".into();
    assert_eq!(outcome(&q), true);
    q.args = vec![json!(false), json!(false)];
    assert!(outcome(&q).is_null());
    q.requirement = "Deploy is denied if frozen or not approved.".into();
    assert_eq!(outcome(&q), false);
    q.requirement = "Deploy is permitted if approved or frozen and not approved.".into();
    assert!(outcome(&q).is_null());
    q.requirement = "Deploy is permitted if approved or frozen. Except on holidays.".into();
    assert!(outcome(&q).is_null());
    q.requirement = "只有 approved 与未 frozen 才允许 deploy。".into();
    assert_eq!(outcome(&q), false);
    q.requirement = "Export is permitted only if approved and not frozen.".into();
    assert!(outcome(&q).is_null());
}

#[test]
fn one_sided_signed_change_never_invents_the_other_branch() {
    let mut q = question(
        "When shifted, subtract drift from start. Otherwise unspecified.",
        "calibrate",
        &[("drift", "i8"), ("shifted", "bool"), ("start", "i16")],
        json!([-9, true, 7]),
        "i32",
    );
    assert_eq!(outcome(&q), 16);
    q.args[1] = json!(false);
    assert!(outcome(&q).is_null());
    q.requirement = "shifted 为假时返回 start 加上 drift，否则返回 start 减去 drift。".into();
    assert_eq!(outcome(&q), -2);
    q.args[1] = json!(true);
    assert_eq!(outcome(&q), 16);
    q.requirement = "When shifted, subtract drift from start, otherwise add start to drift.".into();
    assert!(outcome(&q).is_null());
    q.requirement = "When shifted, subtract drift from start. Round the result.".into();
    assert!(outcome(&q).is_null());
    q.requirement =
        "When shifted, subtract drift from start, otherwise subtract drift from start.".into();
    q.args[2] = json!(32767);
    q.result = "i16".into();
    assert!(outcome(&q).is_null());
}

#[test]
fn bind_complete_names_and_preserve_output_polarity() {
    let mut q = question(
        "When is refund, subtract service fee from subtotal. Otherwise unspecified.",
        "adjust",
        &[
            ("is_refund", "bool"),
            ("subtotal", "i32"),
            ("service_fee", "i32"),
        ],
        json!([true, 12, -3]),
        "i32",
    );
    assert_eq!(outcome(&q), 15);
    q.requirement = q.requirement.replace("service fee", "fee");
    assert!(outcome(&q).is_null());
    let mut q = question(
        "A UTF-8 key passes if and only if it occupies exactly three bytes.",
        "valid_other",
        &[("key", "&str")],
        json!(["树"]),
        "bool",
    );
    assert!(outcome(&q).is_null());
    q.symbol = "key_valid".into();
    assert_eq!(outcome(&q), true);
    q.requirement = "key 的 UTF-8 长度至少三字节时通过，否则拒绝。".into();
    assert_eq!(outcome(&q), true);
    q.requirement = "UTF-8 长度至少三字节时通过，否则拒绝。".into();
    assert!(outcome(&q).is_null());
}

#[test]
fn compound_subjects_and_diagnostics_do_not_supply_missing_facts() {
    let mut q = question(
        "A batch code passes the raw UTF-8 length gate if and only if it occupies fewer than 5 bytes.",
        "batch_ok",
        &[("code", "&str")],
        json!(["📦"]),
        "bool",
    );
    assert_eq!(outcome(&q), true);
    q.args[0] = json!("📦a");
    assert_eq!(outcome(&q), false);
    for subject in ["code", "badge code", "batch badge code"] {
        q.requirement =
            format!("A {subject} passes if and only if its UTF-8 length is fewer than 5 bytes.");
        assert!(outcome(&q).is_null());
        let c = q.candidate();
        assert!(c.interpretation.unresolved[0].contains("Incomplete byte rule"));
    }
    q.requirement = "A batch code is short.".into();
    assert!(q.candidate().interpretation.unresolved[0].contains("encoding"));
    for (symbol, params, result, reason) in [
        ("may_start", vec![("ready", "bool")], "bool", "permission"),
        (
            "apply",
            vec![("score", "i16"), ("step", "i16"), ("reverse", "bool")],
            "i16",
            "arithmetic",
        ),
    ] {
        let q = question(
            "Depends on a separate policy.",
            symbol,
            &params,
            json!([]),
            result,
        );
        let c = q.candidate();
        assert!(c.interpretation.unresolved[0].contains(reason));
        assert!(c.interpretation.premises.is_empty());
    }
}
