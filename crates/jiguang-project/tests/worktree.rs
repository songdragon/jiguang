use jiguang_core::ports::WorkControl;
use jiguang_platform::workspace::Workspace;
use jiguang_project::{Project, State, check_pending, register};
use serde_json::json;
use std::{fs, process::Command};

struct Fixture {
    _dir: tempfile::TempDir,
    ws: Workspace,
    spec: std::path::PathBuf,
}
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q", "--template="])
            .status()
            .unwrap()
            .success()
    );
    let spec = dir.path().join("project.json");
    fs::write(&spec,json!({"version":1,"objective":"Ship a working CLI","behaviors":[
        {"id":"core","requirement":"model exists","decision":"avoid empty patch","paths":["lib"],
        "argv":["/bin/test","-s","lib"]},
        {"id":"entry","requirement":"wire CLI","decision":"compilation cannot prove delivery","paths":["cli"],"depends_on":["core"],
        "argv":["/usr/bin/grep","-qx","connected","cli"]}
    ]}).to_string()).unwrap();
    let ws = Workspace::discover(
        &repo,
        Some(&dir.path().join("data")),
        &WorkControl::default(),
    )
    .unwrap();
    Fixture {
        _dir: dir,
        ws,
        spec,
    }
}

#[tokio::test]
async fn pinned_definition_impact_and_uncertain_turn_survive_restart() {
    let f = fixture();
    let w = WorkControl::default();
    assert!(Project::open(&f.ws).is_err());
    assert_eq!(register(&f.ws, &f.spec, false).unwrap(), 1);
    assert_eq!(register(&f.ws, &f.spec, false).unwrap(), 1);
    let p = Project::open(&f.ws).unwrap();
    assert_eq!(p.revision(), 1);
    assert!(p.why("../outside").is_err());
    assert_eq!(p.why("lib").unwrap().len(), 2);
    fs::write(f.ws.root.join("lib"), "exists").unwrap();
    let r = p.report(&w).await.unwrap();
    assert!(!r.all_registered_passed);
    assert_eq!(r.impact.downstream["entry"], "core");
    assert_eq!(
        r,
        serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap()
    );
    assert!(
        p.brief(&r, "changed")
            .unwrap()
            .contains("compilation cannot prove")
    );
    assert!(p.begin_native("turn0", "stale", &w).await.is_err());
    let held = p
        .begin_native("turn1", &r.snapshot.fingerprint, &w)
        .await
        .unwrap();
    assert!(p.reconcile("turn1").is_err());
    assert!(p.verify_turn(&held, &["entry".into()], &w).await.is_err());
    drop(held);
    let reopened = Project::open(&f.ws).unwrap();
    assert!(check_pending(&f.ws).is_err());
    assert!(
        reopened
            .begin_native("turn2", &r.snapshot.fingerprint, &w)
            .await
            .is_err()
    );
    assert!(reopened.reconcile("other").is_err());
    assert!(register(&f.ws, &f.spec, true).is_err());
    reopened.reconcile("turn1").unwrap();
    let active = reopened
        .begin_native("turn2", &r.snapshot.fingerprint, &w)
        .await
        .unwrap();
    active.confirm().unwrap();
    check_pending(&f.ws).unwrap();
    let old = fs::read_to_string(&f.spec).unwrap();
    fs::write(&f.spec, old.replace("wire CLI", "replace CLI")).unwrap();
    assert_eq!(
        p.definition(1).unwrap().behaviors[1].requirement,
        "wire CLI"
    );
    assert_eq!(register(&f.ws, &f.spec, true).unwrap(), 2);
    assert!(p.report(&w).await.is_err());
    let p = Project::open(&f.ws).unwrap();
    assert!(p.definition(3).is_err());
    assert_eq!(
        p.definition(2).unwrap().behaviors[1].requirement,
        "replace CLI"
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn checking_a_half_patch_cannot_mark_its_missing_entry_green() {
    let f = fixture();
    let w = WorkControl::default();
    register(&f.ws, &f.spec, false).unwrap();
    let p = Project::open(&f.ws).unwrap();
    fs::write(f.ws.root.join("lib"), "compiled").unwrap();
    let before = p.report(&w).await.unwrap();
    let checked = p.verify("changed", &before.snapshot, &w).await.unwrap();
    assert_eq!(checked.checks[0].state, State::Passed, "{checked:?}");
    assert_eq!(checked.checks[1].state, State::Failed);
    assert!(!checked.all_registered_passed);
    let brief = p.brief(&checked, "entry").unwrap();
    assert!(brief.contains("[Failed]") && brief.contains("grep"));
    fs::write(f.ws.root.join("cli"), "connected\n").unwrap();
    assert!(p.verify("all", &before.snapshot, &w).await.is_err());
    let stale = p.report(&w).await.unwrap();
    assert!(stale.checks.iter().all(|c| c.state == State::Stale));
    let checked = p.verify("all", &stale.snapshot, &w).await.unwrap();
    assert!(checked.all_registered_passed, "{checked:?}");
    let again = Project::open(&f.ws).unwrap().report(&w).await.unwrap();
    assert_eq!(again, checked);
    let history = p.history(Some("entry"), 20).unwrap();
    assert_eq!(history.len(), 2);
    assert!(history[0].sequence > history[1].sequence);
    assert_eq!(history[0].receipt.as_ref().unwrap().state, State::Passed);
    let older = history[1].receipt.as_ref().unwrap();
    assert_eq!(older.state, State::Failed);
    fs::write(f.ws.root.join("notes"), "human").unwrap();
    let latest = p.report(&w).await.unwrap();
    assert_eq!(latest.impact.unmapped, ["notes"]);
    assert!(!latest.all_registered_passed);
    let mut revised = p.definition(1).unwrap();
    revised.objective.push_str(" v2");
    fs::write(&f.spec, serde_json::to_vec(&revised).unwrap()).unwrap();
    register(&f.ws, &f.spec, false).unwrap();
    assert_eq!(
        Project::open(&f.ws)
            .unwrap()
            .report(&w)
            .await
            .unwrap()
            .checks[0]
            .state,
        State::Stale
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn missing_verifier_is_an_infrastructure_blocker() {
    let f = fixture();
    let w = WorkControl::default();
    let data = fs::read_to_string(&f.spec)
        .unwrap()
        .replace("/bin/test", "/no-such-jiguang/runner");
    fs::write(&f.spec, data).unwrap();
    register(&f.ws, &f.spec, false).unwrap();
    let project = Project::open(&f.ws).unwrap();
    let snapshot = f.ws.snapshot(&w).await.unwrap();
    let report = project.verify("core", &snapshot, &w).await.unwrap();
    assert_eq!(report.checks[0].state, State::Blocked, "{report:?}");
    assert!(!report.all_registered_passed);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn timeouts_and_rule_changes_are_not_code_regressions() {
    use jiguang_project::Comparison;
    let f = fixture();
    let w = WorkControl::default();
    fs::write(f.ws.root.join("lib"), "ok").unwrap();
    register(&f.ws, &f.spec, false).unwrap();
    let p = Project::open(&f.ws).unwrap();
    let snapshot = f.ws.snapshot(&w).await.unwrap();
    let green = p.verify("core", &snapshot, &w).await.unwrap();
    assert_eq!(green.checks[0].state, State::Passed);
    fs::write(f.ws.root.join("lib"), "").unwrap();
    let snapshot = f.ws.snapshot(&w).await.unwrap();
    let red = p.verify("core", &snapshot, &w).await.unwrap();
    assert_eq!(red.checks[0].comparison, Some(Comparison::Regressed));
    assert!(red.next_action().contains("core"));
    let mut revised = p.definition(1).unwrap();
    revised.behaviors[0].argv = vec!["/bin/sleep".into(), "10".into()];
    revised.behaviors[0].timeout_seconds = 1;
    fs::write(&f.spec, serde_json::to_vec(&revised).unwrap()).unwrap();
    register(&f.ws, &f.spec, false).unwrap();
    let p = Project::open(&f.ws).unwrap();
    let blocked = p.verify("core", &snapshot, &w).await.unwrap();
    assert_eq!(blocked.checks[0].state, State::Blocked);
    assert_eq!(
        blocked.checks[0].comparison,
        Some(Comparison::DifferentRules)
    );
    assert!(blocked.next_action().contains("verifier"));
}

#[test]
fn staged_renames_and_untracked_files_retain_their_exact_names() {
    let f = fixture();
    let w = WorkControl::default();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(&f.ws.root)
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    fs::write(f.ws.root.join("old"), "abc").unwrap();
    git(&["add", "old"]);
    git(&[
        "-c",
        "user.email=fixture@example.org",
        "-c",
        "user.name=Fixture",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "base",
    ]);
    git(&["mv", "old", "a b"]);
    fs::write(f.ws.root.join("extra\nline"), "abc").unwrap();
    assert_eq!(
        f.ws.changed_paths(&w).unwrap(),
        ["a b", "extra\nline", "old"]
    );
    w.cancel.cancel();
    assert!(f.ws.changed_paths(&w).is_err());
    assert!(Workspace::state_path(&f.ws.root.join("missing"), None).is_err());
}
