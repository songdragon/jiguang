//! CLI boundary: no project scripts execute as a side effect of discovery.
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

struct Repo {
    temp: tempfile::TempDir,
    root: PathBuf,
}
impl Repo {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let f = Self { temp, root };
        f.git(&["init", "-q", "--template="]);
        f.write(
            "Cargo.toml",
            "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n",
        );
        f.write("src/lib.rs", "pub fn limit(x:i32)->bool{x>2}\n");
        f.write(
            "tests/api.rs",
            "#[test] fn threshold(){assert!(sample::limit(2));}\n",
        );
        f.git(&["add", "."]);
        f.git(&["commit", "-qm", "initial"]);
        f
    }
    fn git(&self, args: &[&str]) {
        assert!(
            Command::new("git")
                .current_dir(&self.root)
                .args([
                    "-c",
                    "user.name=Local",
                    "-c",
                    "user.email=local@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null"
                ])
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    fn write(&self, name: &str, body: &str) {
        let file = self.root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, body).unwrap();
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .current_dir(&self.root)
            .env("JIGUANG_DATA_DIR", self.temp.path().join("data"))
            .arg("project")
            .args(args)
            .output()
            .unwrap()
    }
    fn read(&self, args: &[&str]) -> Value {
        let r = self.run(args);
        assert!(r.status.success(), "{args:?}: {r:?}");
        serde_json::from_slice(&r.stdout).unwrap()
    }
}
#[test]
fn discovery_choices_cannot_register_or_reuse_an_outdated_preview() {
    let r = Repo::new();
    r.write(
        "build.rs",
        r#"fn main(){std::fs::write("should-never-run","bad").unwrap();panic!()}"#,
    );
    let fix = "pub fn limit(x:i32)->bool{x>=2}";
    r.write("src/lib.rs", fix);
    let view = r.read(&["discover"]);
    let group = &view["groups"][0];
    assert_eq!(group["check"]["name"], "threshold");
    assert_eq!(group["strength"], "linked");
    let id = group["id"].as_str().unwrap();
    let preview = r.read(&["discover", "--select", id]);
    let token = preview["confirm"].as_str().unwrap();
    assert_eq!(preview["catalog"]["behaviors"][0]["argv"][6], "--test");
    r.read(&["discover", "--select", id, "--decision", "dismissed"]);
    assert!(!r.run(&["discover", "--select", id]).status.success());
    r.read(&["discover", "--select", id, "--decision", "saved"]);
    r.write("src/lib.rs", &format!("\n{fix}"));
    let view = r.read(&["why", "src/lib.rs", "--recommendations"]);
    assert_eq!(view["recommendations"]["groups"][0]["decision"], "saved");
    assert!(
        !r.run(&["discover", "--select", id, "--confirm", token])
            .status
            .success()
    );
    assert!(!r.run(&["status"]).status.success());
    let p = r.read(&["discover", "--select", id]);
    let pin = p["confirm"].as_str().unwrap();
    let applied = r.read(&["discover", "--select", id, "--confirm", pin]);
    assert_eq!(applied["revision"], 1);
    assert_eq!(r.read(&["show"]), p["catalog"]);
    assert_eq!(r.run(&["gate"]).status.code(), Some(1));
    assert!(
        !r.run(&["discover", "--select", id, "--confirm", pin])
            .status
            .success()
    );
    r.write(
        "tests/api.rs",
        "#[test] fn threshold(){let _=sample::limit(2);}",
    );
    let now = r.read(&["discover"]);
    assert!(now["groups"].as_array().unwrap().is_empty());
    assert!(now["warnings"].to_string().contains("assertions changed"));
    assert!(now["warnings"].to_string().contains("stale"));
    assert!(!r.root.join("should-never-run").exists());
    assert!(!r.root.join("target").exists());
}
#[test]
fn each_cargo_target_uses_its_real_module_path_and_ignores_disabled_tests() {
    let r = Repo::new();
    r.write(
        "src/main.rs",
        "#[path=\"checks.rs\"] mod other; fn main(){}",
    );
    r.write(
        "src/checks.rs",
        "#[test] fn name(){assert!(true)} #[test] #[ignore] fn off(){assert!(false)}",
    );
    r.write(
        "src/lib.rs",
        "#[cfg(test)] mod local { #[test] fn name(){assert_eq!(1,1);} }",
    );
    r.write("tests/api.rs", "#[test] fn name(){assert!(true)}");
    let list = r.read(&["suggest"]);
    let args: Vec<_> = list["behaviors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["argv"].to_string())
        .collect();
    assert_eq!(args.len(), 3);
    for snippet in [
        r#""--lib","local::name""#,
        r#""--bin","sample","other::name""#,
        r#""--test","api","name""#,
    ] {
        assert!(args.iter().any(|v| v.contains(snippet)), "{args:?}");
    }
    assert!(
        !r.run(&["discover", "--base", "not-a-commit"])
            .status
            .success()
    );
    assert!(
        !r.run(&["discover", "--path", "../elsewhere"])
            .status
            .success()
    );
}
#[test]
fn route_discovery_crosses_http_boundary_without_borrowing_other_methods() {
    let r = Repo::new();
    r.write(
        "src/lib.rs",
        r#"fn api(){a.route("/items", get(fetch).post(save));}
        fn fetch(){} fn save(path:PathBuf){if !path.is_absolute(){bad_request();}}
        #[test] fn relative_denied(){let req=Request::post("/items");assert_eq!(response(req),400);}
        #[test] fn list(){let req=Request::get("/items");assert_eq!(response(req),200);}"#,
    );
    r.git(&["add", "."]);
    r.git(&["commit", "-qm", "routes"]);
    let original = fs::read_to_string(r.root.join("src/lib.rs")).unwrap();
    r.write("src/lib.rs", &original.replace("bad_request();", "deny();"));
    r.git(&["add", "src/lib.rs"]);
    r.write("src/lib.rs", &original);
    let view = r.read(&["discover", "--production-only"]);
    assert_eq!(view["paths"][0]["symbols"], serde_json::json!(["save"]));
    assert_eq!(view["groups"].as_array().unwrap().len(), 1);
    assert_eq!(view["groups"][0]["check"]["name"], "relative_denied");
    assert!(
        view["groups"][0]["evidence"]
            .to_string()
            .contains("POST /items")
    );
}

#[cfg(target_os = "macos")]
#[test]
fn batch_adoption_preserves_reviewed_rules_and_requires_a_real_isolated_test() {
    let r = Repo::new();
    r.write(
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n",
    );
    let definition = r.temp.path().join("existing.json");
    let old = serde_json::json!({"id":"previous","paths":["src/other.rs"],"requirement":"must remain unchanged","decision":"earlier","argv":["/usr/bin/true"]});
    fs::write(
        &definition,
        serde_json::json!({"version":1,"behaviors":[old],"objective":"Preserve behavior"})
            .to_string(),
    )
    .unwrap();
    assert!(
        r.run(&["register", definition.to_str().unwrap()])
            .status
            .success()
    );
    r.write("src/lib.rs", "pub fn limit(x:i32)->bool{x>=2}");
    r.write(
        "tests/api.rs",
        "#[test] fn threshold(){assert!(sample::limit(2)); assert!(!sample::limit(1));}",
    );
    let report = r.read(&["review"]);
    let items = report["recommendations"]["groups"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let ids = items
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join(",");
    let preview = r.read(&["discover", "--select", &ids]);
    assert_eq!(
        preview["catalog"]["behaviors"][0],
        r.read(&["show"])["behaviors"][0]
    );
    assert_eq!(preview["catalog"]["behaviors"].as_array().unwrap().len(), 2);
    assert_eq!(r.read(&["show"])["behaviors"].as_array().unwrap().len(), 1);
    let id = preview["catalog"]["behaviors"][1]["id"].as_str().unwrap();
    let token = preview["confirm"].as_str().unwrap();
    r.read(&["discover", "--select", &ids, "--confirm", token]);
    let before = r.read(&["status", "--json"]);
    assert_eq!(before["checks"][1]["state"], "unchecked");
    let checked = r.read(&["verify", id, "--json"]);
    assert_eq!(checked["checks"][1]["state"], "passed");
    assert_eq!(checked["checks"][0]["state"], "unchecked");
    assert_eq!(r.run(&["gate"]).status.code(), Some(1));
}

#[test]
fn symbol_delta_excludes_unrelated_inline_tests_and_documents_never_get_argv() {
    let r = Repo::new();
    let code =
        "pub struct Count; pub fn value()->usize{1} #[test] fn unrelated(){assert_eq!(value(),1);}";
    r.write("src/lib.rs", code);
    r.git(&["add", "."]);
    r.git(&["commit", "-qm", "other"]);
    r.write("src/lib.rs", &format!("pub use inner::Item; {code}"));
    r.write("notes.md", "# Important\nSee `src/lib.rs`.");
    r.write("check.py", "raise AssertionError('must not run')");
    let view = r.read(&["discover"]);
    assert_eq!(view["paths"][2]["symbols"], serde_json::json!(["Item"]));
    assert!(
        view["paths"][2]["references"]
            .to_string()
            .contains("notes.md")
    );
    assert_eq!(view["paths"][0]["role"], "script");
    assert_eq!(view["paths"][1]["role"], "documentation");
    assert!(view["groups"].as_array().unwrap().is_empty());
}

#[test]
fn decisions_follow_a_unique_move_and_reopen_on_changed_assertions() {
    let r = Repo::new();
    r.write("src/lib.rs", "mod helper;pub use helper::limit;");
    r.write("src/helper.rs", "pub fn limit(x:i32)->bool{x>0}");
    let get = |path: &str| r.read(&["discover", "--path", path]);
    let first = get("src/helper.rs");
    let id = first["groups"][0]["id"].as_str().unwrap();
    r.read(&[
        "discover",
        "--path",
        "src/helper.rs",
        "--select",
        id,
        "--decision",
        "saved",
    ]);
    fs::rename(r.root.join("src/helper.rs"), r.root.join("src/moved.rs")).unwrap();
    r.write("src/lib.rs", "mod moved;pub use moved::limit;");
    let next = get("src/moved.rs");
    assert_eq!(next["groups"][0]["decision"], "saved");
    let new = next["groups"][0]["id"].as_str().unwrap();
    r.read(&[
        "discover",
        "--path",
        "src/moved.rs",
        "--select",
        new,
        "--decision",
        "reset",
    ]);
    assert_eq!(get("src/moved.rs")["groups"][0]["decision"], "new");
    r.read(&[
        "discover",
        "--path",
        "src/moved.rs",
        "--select",
        new,
        "--decision",
        "deferred",
    ]);
    assert!(
        get("src/moved.rs")["paths"][0]["suggestions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    r.write(
        "tests/api.rs",
        "#[test] fn threshold(){assert!(sample::limit(42));}",
    );
    assert_eq!(get("src/moved.rs")["groups"][0]["decision"], "new");
}

#[test]
fn external_reexport_without_local_definition_does_not_panic_or_invent_a_call_chain() {
    let r = Repo::new();
    r.write(
        "src/lib.rs",
        "pub use external::Item; #[test] fn foreign(){assert!(Item::ready());}",
    );
    let impact = r.read(&["impact", "src/lib.rs"]);
    assert!(impact["advisory"]["ambiguous"].to_string().contains("Item"));
    let trace = r.read(&["trace", "Item"]);
    assert_eq!(trace["syntax_candidates"].as_array().unwrap().len(), 1);
}

#[test]
fn private_dependency_method_cannot_explain_a_slice_operation() {
    let r = Repo::new();
    r.write(
        "Cargo.toml",
        "[package]\nname='sample'\nversion='0.1.0'\n[dependencies]\nbounds={path='bounds'}\n",
    );
    r.write(
        "bounds/Cargo.toml",
        "[package]\nname='bounds'\nversion='0.1.0'\n",
    );
    r.write(
        "bounds/src/lib.rs",
        "pub struct Bounds;impl Bounds {fn windows(&self){}}",
    );
    r.write(
        "tests/api.rs",
        "#[test] fn slices(){assert!([1u8,2].windows(2).next().is_some());}",
    );
    let view = r.read(&["discover", "--path", "bounds/src/lib.rs"]);
    assert_eq!(view["groups"], serde_json::json!([]));
    let trace = r.read(&["trace", "windows"]);
    assert_eq!(trace["syntax_candidates"].as_array().unwrap().len(), 1);
}

#[test]
fn summary_prefers_a_call_over_a_risk_word_in_an_unrelated_test() {
    let r = Repo::new();
    r.write(
        "src/lib.rs",
        "pub fn limit(x:i32)->bool { let workspace_update_denied = x<2; !workspace_update_denied }",
    );
    r.write(
        "tests/api.rs",
        "#[test] fn threshold(){assert!(sample::limit(2));}
         #[test] fn workspace_update_denied(){assert!(true);}",
    );
    let result = r.run(&["discover", "--path", "src/lib.rs", "--summary"]);
    assert!(result.status.success());
    let summary = String::from_utf8(result.stdout).unwrap();
    let direct = summary.find("threshold [linked").unwrap();
    let weak = summary.find("workspace_update_denied [candidate").unwrap();
    assert!(direct < weak, "{summary}");
}

fn register_sensor(r: &Repo) {
    register_with(r, "threshold", "boundary", &[]);
}

fn register_with(r: &Repo, requirement: &str, decision: &str, references: &[&str]) {
    let path = r.temp.path().join("checks.json");
    let exact = serde_json::json!({"id":"edge","paths":["tests/api.rs"],"requirement":requirement,"decision":decision,"references":references,"cargo_test":"threshold",
        "argv":["cargo","test","--offline","--locked","-p","sample","--test","api","threshold","--","--exact"]});
    let broad = serde_json::json!({"id":"all-tests","paths":["src/lib.rs"],"requirement":"suite","decision":"broad",
        "argv":["cargo","test","--offline","--locked"]});
    fs::write(
        &path,
        serde_json::json!({"version":1,"behaviors":[exact,broad],"objective":"Learn after review"})
            .to_string(),
    )
    .unwrap();
    assert!(
        r.run(&["register", path.to_str().unwrap()])
            .status
            .success()
    );
}

#[test]
fn reading_or_rejecting_coverage_cannot_start_a_suite_or_grant_a_check() {
    let r = Repo::new();
    assert!(!r.run(&["coverage", "edge"]).status.success());
    register_sensor(&r);
    for args in [
        vec!["coverage", "edge", "--show"],
        vec!["coverage", "all-tests"],
        vec!["coverage", "all"],
    ] {
        let out = r.run(&args);
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("No local coverage")
                || err.contains("indexed, registered Cargo")
                || err.contains("Choose one registered"),
            "{err}"
        );
    }
    assert_eq!(r.read(&["history"]), serde_json::json!([]));
    assert_eq!(
        r.read(&["status", "--json"])["checks"][0]["state"],
        "unchecked"
    );
}

#[cfg(target_os = "macos")]
fn llvm_available() -> bool {
    let libdir = Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .unwrap();
    let tools = PathBuf::from(String::from_utf8(libdir.stdout).unwrap().trim())
        .parent()
        .unwrap()
        .join("bin");
    tools.join("llvm-cov").is_file() && tools.join("llvm-profdata").is_file()
}

#[cfg(target_os = "macos")]
#[path = "discovery/mutation.rs"]
mod mutation;

#[cfg(target_os = "macos")]
#[test]
fn an_isolated_test_recovers_a_deep_call_and_never_changes_the_gate() {
    if !llvm_available() {
        eprintln!("Optional execution test needs the llvm-tools-preview component.");
        return;
    }
    let r = Repo::new();
    r.write(
        "Cargo.lock",
        "version = 4\n[[package]]\nname='sample'\nversion='0.1.0'\n",
    );
    r.write("build.rs", "fn main() {}");
    let code = "pub fn limit(x:i32)->bool { middle(x) }\nfn middle(x:i32)->bool{ layer(x) }\nfn layer(x:i32)->bool{ end(x) }\nfn end(x:i32)->bool { x>=1 }\npub fn unused()->bool{true}";
    r.write("src/lib.rs", code);
    r.git(&["add", "."]);
    r.git(&["commit", "-qm", "many layers"]);
    r.write("src/lib.rs", &code.replace(">=1", ">=2"));
    register_sensor(&r);
    let query = ["discover", "--production-only", "--path", "src/lib.rs"];
    assert_eq!(r.read(&query)["groups"], serde_json::json!([]));
    let result = r.read(&["coverage", "edge"]);
    assert_eq!(result["freshness"], "observed");
    assert_eq!(result["passed"], true);
    let symbols = result["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["symbol"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(symbols, ["limit", "middle", "layer", "end"]);
    assert_eq!(result, r.read(&["coverage", "edge", "--show"]));
    let after = r.read(&query);
    let g = &after["groups"][0];
    assert_eq!(g["strength"], "observed");
    assert_eq!(g["symbol"], "end");
    assert_eq!(g["registered"], serde_json::json!(["edge"]));
    assert_eq!(g["runtime"]["measured_first_line"], 4);
    assert_eq!(g["runtime"]["implementation_changed"], false);
    assert_eq!(r.read(&["history"]), serde_json::json!([]));
    assert_eq!(r.run(&["gate"]).status.code(), Some(1));
    let id = g["id"].as_str().unwrap();
    let proposed = r.read(&["discover", "--path", "src/lib.rs", "--select", id]);
    assert_eq!(proposed["changes"][0]["extend"], "edge");
    r.write("src/lib.rs", &code.replace(">=1", ">=3"));
    let stale = r.read(&query);
    assert_eq!(stale["groups"][0]["strength"], "historical");
    assert_eq!(
        stale["groups"][0]["runtime"]["implementation_changed"],
        true
    );
    assert_eq!(
        r.read(&["coverage", "edge", "--show"])["freshness"],
        "historical"
    );
    assert_eq!(r.run(&["verify", "edge", "--json"]).status.code(), Some(1));
    let failed = r.run(&["coverage", "edge"]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let record: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(record["passed"], false);
    let failed_view = r.read(&query);
    let f = &failed_view["groups"][0];
    assert_eq!(f["risk"], "high");
    assert_eq!(f["runtime"]["passed"], false);
    assert!(f["evidence"].to_string().contains("Recent failure"));
    assert_eq!(r.read(&["history"]).as_array().unwrap().len(), 1);
    r.write(
        "tests/api.rs",
        "#[test] fn threshold(){assert!(!sample::limit(2));}",
    );
    assert_eq!(
        r.read(&["coverage", "edge", "--show"])["freshness"],
        "invalidated"
    );
    let invalid = r.read(&query);
    assert!(
        invalid["warnings"]
            .to_string()
            .contains("coverage invalidated")
    );
    assert_eq!(invalid["groups"], serde_json::json!([]));
}
