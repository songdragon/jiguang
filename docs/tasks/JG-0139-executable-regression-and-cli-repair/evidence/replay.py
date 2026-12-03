#!/usr/bin/env python3
"""Check scoped CLI edits and executable regression repair on preserved official checkpoints."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from unittest.mock import patch

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0135-scoped-paths-and-bindings/evidence"))
sys.path.insert(0, str(TASKS / "JG-0137-current-edit-anchors/evidence"))
import repair_replay
from replay import cli_edit as reference_cli_edit

REGRESSION = "crates/jiguang-cli/tests/search_preview.rs"

# A local probe only. All output is checked through the installed CLI and a recorded tool result.
TEST = r'''
use std::{fs, process::Command};

use serde_json::{Value, json};

#[test]
fn search_returns_the_match_from_a_long_line() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("repo");
    fs::create_dir(&workspace).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&workspace).status().unwrap().success());
    let source = format!("{}jq_fixture_match{}\n", "x".repeat(850), "y".repeat(600));
    fs::write(workspace.join("sample.txt"), source).unwrap();

    let script = temp.path().join("fake.json");
    fs::write(&script, serde_json::to_vec(&[
        json!({"action":"tool","call":{"tool":"search","query":"jq_fixture_match","path":"sample.txt"}}),
        json!({"action":"tool","call":{"tool":"verify","criterion_id":"fixture_exists"}}),
        json!({"action":"finish","message":"done"}),
    ]).unwrap()).unwrap();

    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command.arg("--workspace").arg(&workspace).arg("--data-dir").arg(temp.path().join("state"));
        command
    };
    let acceptance = json!({
        "id":"fixture_exists", "requirement":"The test input exists",
        "argv":["test","-f","sample.txt"]
    }).to_string();
    let result = cli().args(["run", "Search the fixture", "--accept"]).arg(acceptance)
        .arg("--fake-script").arg(&script).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let events = cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let events: Vec<Value> = String::from_utf8(events.stdout).unwrap().lines()
        .map(|line| serde_json::from_str(line).unwrap()).collect();
    let execution = &events.iter().find(|row|
        row["kind"] == "tool_started" && row["intent"]["call"]["tool"] == "search")
        .unwrap()["intent"]["execution_id"];
    let output = events.iter().find(|row|
        row["kind"] == "tool_finished" && row["execution_id"] == *execution)
        .unwrap()["result"]["output"].as_str().unwrap();
    let preview = output.lines().find_map(|line| line.strip_prefix("sample.txt:1:")).unwrap();
    assert!(preview.contains("jq_fixture_match"), "{preview}");
    assert!(preview.len() <= 512, "{preview}");
}
'''


def gpt_calls(request, work, reference):
    body = repair_replay.body_text(request)
    row = next(json.loads(line) for line in body.splitlines()
               if line.startswith("{") and '"current_behavior_and_cli_source"' in line)
    assert row["current_behavior_and_cli_source"]["ready_to_edit"], [
        value["path"] for value in row["current_behavior_and_cli_source"]["source"]
    ]
    assert {tool["name"] for tool in request["tools"]} == {"edit_file", "request_input"}
    return reference_cli_edit(request, work, reference)


def flash_calls(request, work, _reference):
    body = repair_replay.body_text(request)
    row = next(json.loads(line) for line in body.splitlines()
               if line.startswith("{") and '"observed_fake_fixture"' in line)
    contract = row["observed_fake_fixture"]["contract"]
    assert all(value in contract for value in ("JSON array", "--fake-script", "status --events"))
    observation = row["source_observation"]
    assert observation["untrusted_source"].startswith("1 | ")
    assert 'fn write_provider_script' in observation["untrusted_source"]
    count = len((work / REGRESSION).read_text().splitlines())
    assert count == len(observation["untrusted_source"].splitlines())
    assert [tool["name"] for tool in request["tools"]] == ["edit_lines"]
    params = request["tools"][0]["input_schema"]["properties"]
    assert params["start_line"]["enum"] == [1] and params["end_line"]["enum"] == [count]
    return [repair_replay.call("edit_lines", "replace-regression",
                               version_id=observation["version_id"], start_line=1,
                               end_line=count, new=TEST.lstrip())]


def replay(binary, work, reference, out, subject):
    protocol, binding, profile, handler = (
        ("responses", ["--provider", "openai", "--model", "gpt-6.2-sol"],
         "openai-responses-v9", gpt_calls) if subject == "events" else
        ("messages", ["--provider", "deepseek", "--protocol", "messages", "--model",
                      "deepseek-flash", "--thinking", "enabled"],
         "deepseek-flash-messages-v19", flash_calls)
    )
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG_EXECUTABLE_REPLAY_KEY"] = "loopback"
    cli = [binary, "--workspace", work, "--data-dir", out / "state"]
    with repair_replay.ProtocolFixture() as fixture:
        fixture.outputs = [[repair_replay.call("request_input", "stop",
                                               message="Archive checkpoint verification.")]]

        def propose():
            fixture.outputs.insert(0, handler(fixture.requests[0][0], work, reference))

        fixture.on_first = propose
        command = [*cli, "resume", *binding, "--profile", profile,
                   "--api-key-env", "JG_EXECUTABLE_REPLAY_KEY", "--endpoint", fixture.endpoint(protocol),
                   "--max-runs", "1", "--max-tokens", "70000", "--max-output-tokens", "5000",
                   "--max-input-bytes", "32000", "--request-timeout", "25"]
        with (out / "run.log").open("x") as log:
            result = subprocess.run(command, cwd=work, env=env, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=150)
        assert result.returncode == 1 and not fixture.outputs, (out / "run.log").read_text()
    ledger = [json.loads(line) for line in subprocess.check_output(
        [*cli, "status", "--events"], cwd=work, env=env).splitlines()]
    events = [row for row in ledger if row["run_id"] == ledger[-1]["run_id"]]
    checks = [row["result"]["verification_evidence"] for row in events
              if row["kind"] == "tool_finished" and row["result"].get("verification_evidence")]
    observations = {check["criterion_id"]: check["exit_code"] for check in checks}
    assert observations.get("behavior" if subject == "events" else "regression") == 0, observations
    if subject == "search":
        regression = next(check for check in checks if check["criterion_id"] == "regression")
        assert not regression.get("no_tests_executed")
    return {"checks": observations, "request_bytes": [size for _, size in fixture.requests],
            "offered_tools": [tool["name"] for tool in fixture.requests[0][0]["tools"]]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "checkpoints", "matrix", "reference", "out"):
        parser.add_argument(f"--{name}", type=lambda arg: Path(arg).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    with args.binary.open("rb") as binary:
        report = {"binary_sha256": hashlib.file_digest(binary, "sha256").hexdigest()}
    with patch.object(repair_replay, "replay", replay):
        for subject, case in (("events", "openai-events"), ("search", "deepseek-search")):
            report[case] = repair_replay.run(
                args.binary, args.checkpoints / case, args.matrix / case / "workspace",
                args.reference / f"reference-{subject}" / "workspace", args.out / case, subject)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
