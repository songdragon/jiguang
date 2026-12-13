use super::*;

fn site<'a>(plan: &'a Value, op: &str) -> &'a str {
    plan["sites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["before"] == op)
        .unwrap()["id"]
        .as_str()
        .unwrap()
}

fn run_site(r: &Repo, id: &str, verdict: &str) -> Value {
    let out = r.run(&["mutate", "edge", "--run", id]);
    assert_eq!(
        out.status.code(),
        Some(i32::from(verdict != "killed")),
        "{out:?}"
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["authority"], "advisory");
    let trial = &report["results"][id];
    assert_eq!(trial["verdict"], verdict, "{trial}");
    assert_eq!(trial["baseline"], true);
    trial.clone()
}

#[test]
fn a_trial_is_scoped_to_one_observed_predicate_and_cannot_satisfy_the_gate() {
    if !llvm_available() {
        eprintln!("Needs optional llvm-tools-preview");
        return;
    }
    let r = Repo::new();
    r.write(
        "Cargo.lock",
        "version = 4\n[[package]]\nname='sample'\nversion='0.1.0'\n",
    );
    let source = "pub fn limit(x:i32)->bool {\n    if x>=1 && x<3 { return true; }\n    false\n}\npub fn unrelated(x:i32)->bool{x>9}\n";
    r.write("src/lib.rs", source);
    // A rejected build cannot establish that a behavior assertion failed.
    r.write(
        "build.rs",
        r#"fn main(){assert!(!std::fs::read_to_string("src/lib.rs").unwrap().contains("x<=3"));}"#,
    );
    register_sensor(&r);
    let preview = ["mutate", "edge", "--symbol", "limit"];
    assert!(!r.run(&preview).status.success());
    assert!(!r.run(&["mutate", "all-tests"]).status.success());
    let original = r.read(&["coverage", "edge"]);
    let before = r.run(&["gate"]);
    let plan = r.read(&preview);
    assert_eq!(plan["sites"].as_array().unwrap().len(), 4);
    assert_eq!(plan["results"], serde_json::json!({}));
    assert_eq!(
        r.read(&["mutate", "edge", "--symbol", "unrelated"])["sites"],
        serde_json::json!([])
    );
    assert!(
        !r.run(&["mutate", "edge", "--run", "stale"])
            .status
            .success()
    );
    let missed = site(&plan, ">=");
    let detected = site(&plan, "x>=1 && x<3");
    let rejected = site(&plan, "<");
    let first = run_site(&r, missed, "survived");
    assert_eq!(first["mutant"], true);
    assert_eq!(first["control"], true);
    let second = run_site(&r, detected, "killed");
    assert_eq!(second["mutant"], false);
    assert_eq!(second["control"], true);
    let incomplete = run_site(&r, rejected, "inconclusive");
    assert!(incomplete["mutant"].is_null() && incomplete["control"].is_null());
    assert!(incomplete["problem"].is_string());
    let replay = r.read(&preview);
    assert_eq!(replay["results"].as_object().unwrap().len(), 3);
    assert_eq!(replay["results"][missed], first);
    assert_eq!(
        fs::read_to_string(r.root.join("src/lib.rs")).unwrap(),
        source
    );
    assert_eq!(r.read(&["coverage", "edge", "--show"]), original);
    assert_eq!(r.read(&["history"]), serde_json::json!([]));
    let after = r.run(&["gate"]);
    assert_eq!(after.status.code(), Some(1));
    assert_eq!(before.stdout, after.stdout);
    let why = ["discover", "--path", "src/lib.rs"];
    let view = r.read(&why);
    let group = &view["groups"][0];
    assert_eq!(group["runtime"]["mutations"].as_array().unwrap().len(), 3);
    assert_eq!(group["risk"], "high");
    let summary = r.run(&["discover", "--path", "src/lib.rs", "--summary"]);
    assert!(String::from_utf8_lossy(&summary.stdout).contains("Mutation survived"));
    r.write("src/lib.rs", &source.replace("x>=1", "x>=0"));
    assert!(!r.run(&["mutate", "edge", "--run", missed]).status.success());
    let old = r.read(&why);
    assert_eq!(old["groups"][0]["strength"], "historical");
    assert!(old["groups"][0]["runtime"].get("mutations").is_none());
    r.read(&["coverage", "edge"]);
    assert!(!r.run(&["mutate", "edge", "--run", missed]).status.success());
    assert_eq!(r.read(&preview)["results"], serde_json::json!({}));
}

fn enable_fake(r: &Repo, proposals: &[Value]) {
    let path = r.temp.path().join("proposals.json");
    let turns: Vec<_> = proposals
        .iter()
        .map(|v| serde_json::json!({"action":"finish","message":v.to_string()}))
        .collect();
    fs::write(&path, serde_json::to_vec(&turns).unwrap()).unwrap();
    r.read(&["engine", "enable", "--fake-script", path.to_str().unwrap()]);
}

fn survivor(r: &Repo) -> String {
    r.write(
        "Cargo.lock",
        "version = 4\n[[package]]\nname='sample'\nversion='0.1.0'\n",
    );
    register_with(
        r,
        "Acceptance: sample::limit(1) == true",
        "Acceptance: sample::limit(3) == true",
        &[],
    );
    r.read(&["coverage", "edge"]);
    let plan = r.read(&["mutate", "edge"]);
    let id = site(&plan, ">=");
    run_site(r, id, "survived");
    id.into()
}

#[test]
fn proposals_cannot_edit_the_workspace_until_a_new_assertion_kills_the_same_mutation() {
    if !llvm_available() {
        return;
    }
    let r = Repo::new();
    let production = "pub fn limit(x:i32)->bool {\n    x>=1\n}\n";
    r.write("src/lib.rs", production);
    let test = "#[test]\nfn threshold(){\n    assert!(sample::limit(2));\n}\n";
    r.write("tests/api.rs", test);
    let id = survivor(&r);
    let preview = ["strengthen", "edge", &id];
    let apply = ["strengthen", "edge", &id, "--apply"];
    assert!(!r.run(&preview).status.success());
    let call =
        |x, expected| serde_json::json!({"call":"sample::limit","args":[x],"expect":expected});
    let injected =
        serde_json::json!({"call":"sample::limit","args":[1],"expect":true,"path":"src/lib.rs"});
    enable_fake(&r, &[injected, call(1, false)]);
    let failure = r.run(&apply);
    assert_eq!(failure.status.code(), Some(1), "{failure:?}");
    let rejected: Value = serde_json::from_slice(&failure.stdout).unwrap();
    assert!(rejected["attempts"][0]["trial"].is_null());
    assert!(rejected["attempts"][1]["trial"].is_null());
    assert_eq!(rejected["decision"], "rejected");
    assert_eq!(
        rejected["attempts"][1]["assessment"]["expected"],
        "contradicted"
    );
    assert_eq!(rejected["eligible_to_apply"], false);
    assert_eq!(rejected["applied"], false);
    assert_eq!(
        fs::read_to_string(r.root.join("tests/api.rs")).unwrap(),
        test
    );
    enable_fake(&r, &[call(3, true), call(1, true)]);
    let before = r.run(&["gate"]);
    let report = r.read(&preview);
    assert_eq!(report["attempts"][0]["trial"]["verdict"], "survived");
    assert_eq!(report["attempts"][1]["trial"]["verdict"], "killed");
    assert_eq!(report["applied"], false);
    assert_eq!(
        fs::read_to_string(r.root.join("tests/api.rs")).unwrap(),
        test
    );
    assert_eq!(before.stdout, r.run(&["gate"]).stdout);
    assert_eq!(
        r.read(&["mutate", "edge"])["results"][&id]["verdict"],
        "survived"
    );
    enable_fake(&r, &[call(1, true)]);
    let published = r.read(&apply);
    assert_eq!(published["applied"], true);
    assert_eq!(published["site"]["id"], id);
    assert_eq!(
        fs::read_to_string(published["recovery"].as_str().unwrap()).unwrap(),
        test
    );
    assert_eq!(
        fs::read_to_string(r.root.join("tests/api.rs")).unwrap(),
        test.replace("}\n", "    assert!(sample::limit(1));\n}\n")
    );
    assert_eq!(
        fs::read_to_string(r.root.join("src/lib.rs")).unwrap(),
        production
    );
    assert!(!r.run(&apply).status.success());
    assert_eq!(r.read(&["history"]), serde_json::json!([]));
    assert_eq!(
        r.read(&["coverage", "edge", "--show"])["freshness"],
        "invalidated"
    );
    assert!(!r.run(&["gate"]).status.success());
    assert_eq!(
        r.read(&["engine", "billing"])["pending"],
        serde_json::json!([])
    );
}

#[test]
fn official_thinking_proposals_reach_local_admission_and_remove_private_replay() {
    if !llvm_available() {
        return;
    }
    let r = Repo::new();
    r.write("src/lib.rs", "pub fn limit(x:i32)->bool { x>=1 }\n");
    let site = survivor(&r);
    let rates = r.temp.path().join("rates.json");
    fs::write(
        &rates,
        r#"{"currency":"USD","limit_nanos":1,"input_nanos":1,"cached_nanos":0,"output_nanos":1}"#,
    )
    .unwrap();
    for (provider, model) in [("bigmodel", "glm-5.4"), ("deepseek", "deepseek-flash")] {
        r.read(&[
            "engine",
            "enable",
            "--provider",
            provider,
            "--model",
            model,
            "--protocol",
            "messages",
            "--pricing",
            rates.to_str().unwrap(),
            "--api-key-env",
            "OFFLINE_DUMMY",
            "--max-input-bytes",
            "1",
        ]);
        let data = r.temp.path().join("data");
        // Fail locally before billing or network I/O, without a provider key.
        let result = Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .current_dir(&r.root)
            .env("JIGUANG_DATA_DIR", &data)
            .env("OFFLINE_DUMMY", "offline")
            .args(["project", "strengthen", "edge", &site])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("input_byte_limit"),
            "{result:?}"
        );
        let billing = r.read(&["engine", "billing"]);
        assert_eq!(billing, serde_json::json!({"pending":[],"currencies":[]}));
        let state = fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|p| p.join("tasks.sqlite3").exists())
            .unwrap();
        assert!(!fs::read_dir(state).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("proposal-")
        }));
    }
}

fn observed(r: &Repo) -> String {
    r.read(&["coverage", "edge"]);
    let plan = r.read(&["mutate", "edge"]);
    let id = site(&plan, ">=");
    run_site(r, id, "survived");
    id.to_owned()
}

#[test]
fn local_confirmation_binds_evidence_and_reuses_only_the_same_contract() {
    if !llvm_available() {
        return;
    }
    let r = Repo::new();
    r.write(
        "Cargo.lock",
        "version = 4\n[[package]]\nname='sample'\nversion='0.1.0'\n",
    );
    r.write("src/lib.rs", "pub fn limit(x:i32)->bool { x>=1 && x<4 }\n");
    let table = "| x | expect |\n| --- | --- |\n| 1 | true |\n| 4 | false |\n";
    r.write("policy.md", table);
    register_with(&r, "Use the policy", "Boundary", &["policy.md"]);
    let id = observed(&r);
    let plan = r.read(&["mutate", "edge"]);
    let other = site(&plan, "<");
    run_site(&r, other, "survived");
    let cmd = ["contracts", "edge", &id];
    let first = r.read(&cmd);
    let fact = &first["contract"]["facts"][2];
    assert_eq!(fact["source"], "policy.md");
    assert_eq!(first["contract"]["survivors"], 2);
    let token = fact["id"].as_str().unwrap();
    let classify = |site: &str, x, expect| {
        let case = serde_json::json!({"call":"sample::limit","args":[x],"expect":expect});
        r.read(&["contracts", "edge", site, "--check", &case.to_string()])["assessment"]["decision"]
            .clone()
    };
    assert_eq!(classify(&id, 1, true), "suggestion");
    assert!(
        !r.run(&["contracts", "edge", &id, "--confirm", "not-a-rule"])
            .status
            .success()
    );
    r.read(&["contracts", "edge", &id, "--confirm", token]);
    assert_eq!(classify(&id, 1, true), "supported");
    assert_eq!(classify(other, 4, false), "supported");
    r.read(&["contracts", "edge", other, "--revoke", token]);
    assert_eq!(classify(&id, 1, true), "suggestion");
    r.read(&["contracts", "edge", &id, "--confirm", token]);
    r.write("notes.md", "Unrelated change.");
    assert!(!r.run(&cmd).status.success());
    let newer = observed(&r);
    assert_eq!(classify(&newer, 1, true), "supported");
    r.write("policy.md", &table.replace("1 | true", "1 | false"));
    assert!(!r.run(&["contracts", "edge", &newer]).status.success());
    let refreshed = observed(&r);
    assert_eq!(classify(&refreshed, 1, true), "suggestion");
    assert!(
        !r.run(&["contracts", "edge", &refreshed, "--confirm", token])
            .status
            .success()
    );
    register_with(&r, "Use the policy", "New registration", &["policy.md"]);
    assert!(!r.run(&["contracts", "edge", &refreshed]).status.success());
    assert_eq!(r.read(&["history"]), serde_json::json!([]));
}

#[test]
fn the_only_distinguishing_input_can_be_ruled_out_without_an_engine() {
    if !llvm_available() {
        return;
    }
    let r = Repo::new();
    r.write(
        "Cargo.lock",
        "version = 4\n[[package]]\nname='sample'\nversion='0.1.0'\n",
    );
    r.write("src/lib.rs", "pub fn limit(x:i8)->bool { x>=0 }\n");
    register_with(&r, "非零输入，零的结果未指定", "Only valid inputs", &[]);
    let id = observed(&r);
    let plan = r.read(&["contracts", "edge", &id]);
    let token = plan["contract"]["facts"][0]["id"].as_str().unwrap();
    r.read(&["contracts", "edge", &id, "--confirm", token]);
    let result = r.run(&["strengthen", "edge", &id, "--apply"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["decision"], "equivalent");
    assert_eq!(report["attempts"], serde_json::json!([]));
    assert_eq!(report["applied"], false);
    assert!(report["insertion"].is_null());
}

#[test]
fn a_same_named_second_function_cannot_inherit_an_acceptance_example() {
    if !llvm_available() {
        return;
    }
    let r = Repo::new();
    r.write(
        "src/lib.rs",
        "pub fn limit(x:i32)->bool { x>=1 }\npub mod other { pub fn limit(x:i32)->bool {x>5} }\n",
    );
    let id = survivor(&r);
    let case = serde_json::json!({"call":"sample::limit","args":[1],"expect":true});
    let plan = r.read(&["contracts", "edge", &id, "--check", &case.to_string()]);
    assert_eq!(plan["assessment"]["decision"], "suggestion");
    assert!(plan["contract"]["entry"].is_null());
    assert_eq!(plan["assessment"]["probe"], false);
}
