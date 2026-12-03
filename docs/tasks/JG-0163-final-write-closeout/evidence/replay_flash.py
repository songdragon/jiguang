#!/usr/bin/env python3
"""Use the saved Flash tool response with a target directory private to this workspace."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
source = TASKS / "JG-0161-regression-adequacy/evidence/checkpoint.py"
spec = spec_from_file_location("checkpoint", source)
checkpoint = module_from_spec(spec)
spec.loader.exec_module(checkpoint)
fixture = checkpoint.load("protocol_fixture", checkpoint.ROOT / "evals/recover.py")
FLASH = TASKS / "JG-0162-scoped-regression-repair/evidence/flash"
TEST = "crates/jiguang-cli/tests/search_preview.rs"
FORMATTER = json.dumps(["rustfmt", "--edition", "2024", "--config", "skip_children=true", TEST])


def replay(binary, directory):
    task = checkpoint.prepare("flash", directory)
    cli = [binary, "--workspace", directory / "workspace", "--data-dir", directory / "state"]
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_REPLAY_API_KEY"] = "loopback"
    old = list(map(json.loads, (FLASH / "events.jsonl").read_text().splitlines()))
    edit = next(row["intent"]["call"] for row in old
                if row["seq"] == 197 and row["kind"] == "tool_started")
    reason = next(row["run"]["repair_regression"]["reason"] for row in old
                  if row["seq"] == 190 and row["kind"] == "run_started")
    assert edit["tool"] == "edit_file" and edit["path"] == TEST
    with fixture.ProtocolFixture() as server:
        def respond():
            wire, _ = server.requests[-1]
            text = "\n".join(block["text"] for message in wire["messages"]
                             for block in message["content"] if block.get("type") == "text")
            version, = re.findall(rf"Current source \(untrusted\): {re.escape(TEST)}, version_id=(\d+)", text)
            server.outputs = [[fixture.call("edit_file", "recorded-flash-edit", path=edit["path"],
                                            version_id=int(version), edits=edit["edits"])]]

        server.on_first = respond
        command = [*cli, "resume", task, "--provider", "deepseek", "--model", "deepseek-flash",
                   "--protocol", "messages", "--thinking", "enabled",
                   "--profile", "deepseek-flash-messages-v19", "--endpoint", server.endpoint("messages"),
                   "--api-key-env", "JG_REPLAY_API_KEY", "--max-input-bytes", "32000",
                   "--max-tokens", "32000", "--max-steps", "1", "--max-tools", "28",
                   "--max-output-tokens", "2400", "--repair-regression", "regression",
                   "--input", reason, "--format-on-closeout", "format",
                   "--allow-command", FORMATTER]
        result = subprocess.run(command, env=env, text=True, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=270)
    (directory / "run.log").write_text(result.stdout)
    events = subprocess.check_output(
        [*cli, "status", task, "--events", "--after", "156"], env=env, text=True)
    (directory / "events.jsonl").write_text(events)
    rows = list(map(json.loads, events.splitlines()))
    report = rows[-1]["report"]
    calls = [row["intent"]["call"] for row in rows if row["kind"] == "tool_started"]
    formatted = next(call["argv"] for call in calls if call["tool"] == "run_command")
    format_index = next(i for i, call in enumerate(calls) if call["tool"] == "run_command")
    checks = [call["criterion_id"] for call in calls[format_index + 1:] if call["tool"] == "verify"]
    assert result.returncode == 1 and len(server.requests) == 1, result.stdout
    assert report["outcome"] == "budget_exhausted" and report["steps"] == 1, report
    assert not report["missing_criteria"], report
    assert len(checks) == len(set(checks)) == 5, checks
    assert formatted == json.loads(FORMATTER), formatted
    assert all(check["evidence"]["after"] == report["workspace_snapshot"]
               for check in report["verified_checks"]), report
    return {"fixture_requests": len(server.requests), "paid_requests": 0,
            "outcome": report["outcome"], "pending_review": True,
            "checks_after_format": checks,
            "patch_sha256": candidate_hash(directory),
            "run_tools": report["tools"]}


def candidate_hash(directory):
    _, patch = checkpoint.base.prior.bench.migration.paths_and_patch(directory / "workspace")
    return sha256(patch.encode()).hexdigest()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--out", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    print(json.dumps(replay(args.binary, args.out), indent=2))
