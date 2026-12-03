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

    let prefix = "p".repeat(900);
    let suffix = "s".repeat(900);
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

    let records: Vec<serde_json::Value> = events
        .lines()
        .map(|line| serde_json::from_str(line).expect("each event line should be JSON"))
        .collect();

    let started = records
        .iter()
        .find(|record| {
            record["kind"] == "tool_started" && record["tool"] == "search"
        })
        .expect("durable search tool_started event");
    let execution_id = started["execution_id"]
        .as_str()
        .expect("search tool_started execution ID");
    let finished = records
        .iter()
        .find(|record| {
            record["kind"] == "tool_finished"
                && record["execution_id"] == execution_id
                && record["tool"] == "search"
        })
        .unwrap_or_else(|| {
            panic!("durable search tool_finished event for {execution_id} in: {events}")
        });
    let output = finished["output"]
        .as_str()
        .or_else(|| finished["result"]["output"].as_str())
        .unwrap_or_else(|| panic!("search tool_finished output in: {events}"));

    assert!(
        output.contains("sample.txt:1:"),
        "search output should retain the path and line number in: {output}"
    );
    assert!(
        output.contains("needle"),
        "search preview should keep the matching literal visible in: {output}"
    );
    assert!(
        output.contains('…'),
        "a long-line search preview should mark omitted text in: {output}"
    );
    let preview = output
        .split_once("sample.txt:1:")
        .map(|(_, rest)| rest)
        .expect("path and line number prefix");
    let preview = preview.split('\n').next().unwrap_or(preview);
    assert!(
        preview.len() <= 512,
        "preview should be at most 512 UTF-8 bytes, got {} in: {preview}",
        preview.len()
    );
    assert!(
        preview.contains(&"p".repeat(500)),
        "preview should preserve contiguous source text around the match in: {preview}"
    );
}
