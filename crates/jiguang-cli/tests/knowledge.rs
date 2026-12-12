use serde_json::Value;
use std::{
    fs,
    process::{Command, Output},
};

fn parse(run: Output) -> Value {
    assert!(run.status.success(), "{run:?}");
    serde_json::from_slice(&run.stdout).unwrap()
}

#[test]
fn discovery_recovers_intent_without_running_or_authorizing_commands() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    for package in ["library", "entry", "unrelated"] {
        fs::create_dir_all(root.join(package).join("src")).unwrap();
        let dep = if package == "entry" {
            "[dependencies]\nlibrary={path='../library'}"
        } else {
            ""
        };
        fs::write(
            root.join(package).join("Cargo.toml"),
            format!("[package]\nname='{package}'\nversion='0.1.0'\n{dep}"),
        )
        .unwrap();
    }
    fs::write(
        root.join("library/src/lib.rs"),
        "pub struct Count; pub fn compute(_: Count)->u8{1}",
    )
    .unwrap();
    fs::write(
        root.join("entry/src/lib.rs"),
        r#"
        fn launch()->u8{library::compute(library::Count)}
        mod tests { #[test] fn wired(){assert_eq!(super::launch(),1);} }
    "#,
    )
    .unwrap();
    fs::write(
        root.join("unrelated/src/lib.rs"),
        "#[test] fn unrelated(){ external::compute(); }",
    )
    .unwrap();
    fs::write(
        root.join("reason.md"),
        "# Keep the public entry\nUse `compute` through the CLI.",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "secret.rs\n").unwrap();
    fs::write(root.join("secret.rs"), "fn ignored(){}").unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(&root)
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false"
                ])
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q", "--template="]);
    git(&["add", "."]);
    git(&["commit", "-qm", "Preserve old entry"]);
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .current_dir(&root)
            .env("JIGUANG_DATA_DIR", dir.path().join("state"))
            .args(args)
            .output()
            .unwrap()
    };
    let today = run(&["today"]);
    assert!(
        today.status.success()
            && String::from_utf8_lossy(&today.stdout).contains("No registered checks")
    );
    let index = parse(run(&["project", "index"]));
    assert_eq!(index["tests"], 2);
    assert_eq!(index["symbols"], 5);
    assert!(!run(&["project", "trace", "ignored"]).status.success());
    let trace = parse(run(&["project", "trace", "compute"]));
    assert!(
        trace["commits"]["library/src/lib.rs"][0]
            .as_str()
            .unwrap()
            .contains("Preserve old entry")
    );
    assert_eq!(trace["documents"][0]["heading"], "Keep the public entry");
    let impact = parse(run(&["project", "impact", "library/src/lib.rs"]));
    assert_eq!(
        impact["advisory"]["caller_files"],
        serde_json::json!(["entry/src/lib.rs"])
    );
    let draft = parse(run(&["project", "suggest", "Count"]));
    assert_eq!(draft["behaviors"].as_array().unwrap().len(), 1);
    assert_eq!(draft["behaviors"][0]["cargo_test"], "tests::wired");
    assert!(!run(&["project", "status"]).status.success());
    let rules = dir.path().join("reviewed.json");
    fs::write(&rules, draft.to_string()).unwrap();
    assert!(
        run(&["project", "register", rules.to_str().unwrap()])
            .status
            .success()
    );
    fs::write(root.join("library/src/lib.rs"), "pub fn new_api(){}").unwrap();
    assert!(!run(&["project", "trace", "compute"]).status.success());
    fs::remove_file(root.join("entry/src/lib.rs")).unwrap();
    let status = run(&["today"]);
    assert!(String::from_utf8_lossy(&status.stdout).contains("missing mapping entry/src/lib.rs"));
    let missing = parse(run(&["project", "trace", "entry/src/lib.rs"]));
    assert_eq!(missing["syntax_candidates"], serde_json::json!([]));
    fs::write(root.join("library/src/lib.rs"), "fn ??").unwrap();
    assert_eq!(
        parse(run(&["project", "index"]))["incomplete"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!run(&["project", "suggest", "missing"]).status.success());
    assert!(!run(&["project", "trace", "../outside"]).status.success());
}
