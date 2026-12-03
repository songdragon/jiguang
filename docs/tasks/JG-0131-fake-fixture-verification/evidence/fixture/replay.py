#!/usr/bin/env python3
"""Run a real nested verifier through a scripted Flash Messages repair."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[5]
TASKS = ROOT / "docs/tasks"
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call
from grade import prepare

TEST = "crates/jiguang-cli/tests/fixture_replay.rs"
SOURCE = r'''
use std::{fs, process::Command};
use serde_json::{Value, json};

#[test]
fn verify_real_fixture_file() {
    let scratch = tempfile::tempdir().unwrap();
    let workspace = scratch.path().join("repo");
    fs::create_dir(&workspace).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&workspace)
        .status().unwrap().success());
    let input = "prepared sample\n";
    fs::write(workspace.join("created.txt"), input).unwrap();
    let expected = scratch.path().join("expected");
    fs::write(&expected, input).unwrap();

    let script = scratch.path().join("fake.json");
    let turns = json!([
        {"action":"tool","call":{"tool":"verify","criterion_id":"behavior"}},
        {"action":"finish","message":"done"},
        {"action":"finish","message":"done"},
        {"action":"finish","message":"done"}
    ]);
    fs::write(&script, turns.to_string()).unwrap();
    let accept = json!({"id":"behavior","requirement":"Compare the prepared file",
        "argv":["cmp","app.py",expected]});
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command.arg("--workspace").arg(&workspace)
            .arg("--data-dir").arg(scratch.path().join("state"));
        command
    };
    let result = cli().args(["run","Verify the fixture","--accept",&accept.to_string()])
        .arg("--fake-script").arg(&script).output().unwrap();
    assert_eq!(result.status.code(), Some(0), "{}\n{}", String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
    let events = cli().args(["status","--events"]).output().unwrap();
    assert!(events.status.success());
    let events = String::from_utf8(events.stdout).unwrap();
    assert!(events.lines().map(|line| serde_json::from_str::<Value>(line).unwrap())
        .any(|event| event["kind"] == "tool_finished"
            && event["result"]["verification_evidence"]["exit_code"] == 0));
}
'''.lstrip()


def process(command, log, env):
    with log.open("x") as output:
        return subprocess.run(command, env=env, stdout=output,
                              stderr=subprocess.STDOUT, timeout=100).returncode


def events(prefix, env):
    return [json.loads(line) for line in subprocess.check_output(
        [*prefix, "status", "--events"], env=env).splitlines()]


def check(binary, case, target):
    prepare("search", case)
    workspace = case / "workspace"
    argv = ["cargo", "test", "-p", "jiguang-cli", "--test", "fixture_replay",
            "--locked", "--offline", "--target-dir", str(target)]
    checks = [
        dict(id="quality", requirement="The integration test passes", argv=argv),
        dict(id="regression", requirement="Verify the actual fixture file exists", argv=argv,
             after_write=TEST),
    ]
    flags = [value for check in checks for value in ("--accept", json.dumps(check))]
    initial = case / "initial.json"
    initial.write_text(json.dumps([
        dict(action="tool", call=dict(tool="write_file", path=TEST,
                                     contents=SOURCE, expected_sha256=None)),
        dict(action="needs_input", message="Preserve the failed verification checkpoint."),
    ]))
    env = {key: val for key, val in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG_FIXTURE_KEY"] = "loopback"
    prefix = [binary, "--workspace", workspace, "--data-dir", case / "state"]
    task = f"Repair the nested fixture comparison in `{TEST}`. Keep the real event assertion."
    assert process([*prefix, "run", task, "--fake-script", initial, *flags],
                   case / "initial.log", env) == 1
    initial_events = events(prefix, env)
    assert any("Command [\"cmp\", \"app.py\"," in row["result"]["output"]
               for row in initial_events if row["kind"] == "tool_finished")
    line, old = next((n, row) for n, row in enumerate(SOURCE.splitlines(), 1)
                     if '"argv":["cmp","app.py",expected]' in row)
    with ProtocolFixture() as server:
        done = [dict(type="message", content=[dict(type="output_text",
                    text=json.dumps(dict(outcome="finish", message="Fixture verified.")))])]
        server.outputs = [done]

        def reply():
            request, _ = server.requests[0]
            assert [tool["name"] for tool in request["tools"]] == ["edit_line_ranges"]
            facts = body_text(request)
            assert 'observed in fixture source: {"created.txt"}' in facts
            assert 'tool_finished.result.output' in facts
            version, = request["tools"][0]["input_schema"]["properties"]["version_id"]["enum"]
            server.outputs.insert(0, [call("edit_line_ranges", "fix", version_id=version,
                edits=[dict(start_line=line, end_line=line,
                            new=old.replace("app.py", "created.txt"))])])

        server.on_first = reply
        assert process([*prefix, "resume", "--provider", "deepseek", "--protocol", "messages",
                        "--model", "deepseek-flash", "--profile", "deepseek-flash-messages-v19",
                        "--endpoint", server.endpoint("messages"), "--api-key-env", "JG_FIXTURE_KEY",
                        "--max-tokens", "30000", "--max-output-tokens", "1000", "--max-tools", "20"],
                       case / "candidate.log", env) == 0
    report = events(prefix, env)
    run_id = report[-1]["run_id"]
    current = [row for row in report if row["run_id"] == run_id]
    actions = [row["intent"]["call"] for row in current if row["kind"] == "tool_started"]
    assert [item["tool"] for item in actions] == ["read_file", "edit_file", "verify", "verify"], actions
    assert actions[2]["criterion_id"] == "regression" and actions[3]["criterion_id"] == "quality"
    assert report[-1]["report"]["outcome"] == "completed"
    return dict(binary_sha256=sha256(binary.read_bytes()).hexdigest(),
                tools=[item["tool"] for item in actions],
                verified=[item["criterion_id"] for item in actions[2:]],
                request_bytes=[size for _, size in server.requests], outcome="completed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "case", "target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    print(json.dumps(check(args.binary, args.case, args.target), indent=2))


if __name__ == "__main__":
    main()
