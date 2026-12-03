//! Regression coverage for long-line search previews.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDirs {
    workspace: PathBuf,
    data: PathBuf,
}

impl TempDirs {
    fn new(label: &str) -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after the Unix epoch")
            .as_nanos();
        let workspace = std::env::temp_dir().join(format!(
            "jiguang-search-preview-{label}-{}-{unique}",
            std::process::id()
        ));
        let data = std::env::temp_dir().join(format!(
            "jiguang-search-preview-data-{label}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&workspace).expect("create temporary workspace");
        fs::create_dir_all(&data).expect("create temporary data directory");
        Self { workspace, data }
    }
}

impl Drop for TempDirs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.workspace);
        let _ = fs::remove_dir_all(&self.data);
    }
}

fn run_jiguang(dirs: &TempDirs, args: &[&str]) -> std::process::Output {
    let output = Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .arg("--data-dir")
        .arg(&dirs.data)
        .args(args)
        .current_dir(&dirs.workspace)
        .output()
        .expect("run jiguang");
    assert!(
        output.status.success(),
        "jiguang {args:?} failed with {}:\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    output
}

#[test]
fn search_preview_keeps_literal_visible_on_long_lines() {
    let dirs = TempDirs::new("long-line");

    let init = Command::new("git")
        .args(["init", "-q", "--template="])
        .current_dir(&dirs.workspace)
        .output()
        .expect("initialize temporary Git workspace");
    assert!(
        init.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    let prefix = "p".repeat(400);
    let suffix = "s".repeat(400);
    fs::write(
        dirs.workspace.join("sample.txt"),
        format!("{prefix}needle{suffix}\n"),
    )
    .expect("write search fixture");

    let script = r#"[
  {
    "action": "tool",
    "call": {
      "path": "sample.txt",
      "query": "needle",
      "tool": "search"
    }
  },
  {
    "action": "tool",
    "call": {
      "criterion_id": "behavior",
      "tool": "verify"
    }
  },
  {
    "action": "finish",
    "message": "Checked the long-line search preview."
  }
]"#;
    fs::write(dirs.workspace.join("fake-search.json"), script).expect("write fake script");

    run_jiguang(
        &dirs,
        &[
            "run",
            "Inspect the fixture",
            "--fake-script",
            "fake-search.json",
            "--accept",
            r#"{"id":"behavior","requirement":"Run the fixture check","argv":["true"]}"#,
        ],
    );

    let events = run_jiguang(&dirs, &["status", "--events"]);
    let events = String::from_utf8(events.stdout).expect("status events should be UTF-8");

    assert!(
        events.contains(r#""kind":"tool_finished""#),
        "missing durable tool_finished event in: {events}"
    );
    assert!(
        events.contains(r#""tool":"search""#),
        "missing durable search event in: {events}"
    );
    assert!(
        events.contains("sample.txt:1:"),
        "search output should retain the path and line number in: {events}"
    );
    assert!(
        events.contains("needle"),
        "search preview should keep the matching literal visible in: {events}"
    );
    assert!(
        events.contains('…'),
        "a long-line search preview should mark omitted text in: {events}"
    );
}
