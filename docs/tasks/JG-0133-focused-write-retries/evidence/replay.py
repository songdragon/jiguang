#!/usr/bin/env python3
"""Replay the three recorded provider failures without contacting a model API."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[4]
TASKS = ROOT / "docs/tasks"
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call
from grade import migration

BINDINGS = {
    "openai-events": ("responses", ["--provider", "openai", "--model", "gpt-6.2-sol",
                                     "--profile", "openai-responses-v9"]),
    "deepseek-search": ("messages", ["--provider", "deepseek", "--protocol", "messages", "--model", "deepseek-flash",
                                     "--profile", "deepseek-flash-messages-v19",
                                     "--thinking", "enabled"]),
    "glm-search": ("messages", ["--provider", "anthropic", "--protocol", "messages", "--model", "glm-5.4",
                                "--profile", "baseline"]),
}


def capture(binary, case, out, *, proposal=None):
    out.mkdir(parents=True)
    work = case / "workspace"
    _, patch = migration.paths_and_patch(work)
    assert patch.encode() == (case / "candidate.diff").read_bytes()
    shutil.copytree(case / "state", out / "state")

    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_REPLAY_KEY"] = "loopback"
    cli = [binary, "--workspace", work, "--data-dir", out / "state"]
    protocol, binding = BINDINGS[case.name]
    with ProtocolFixture() as fixture:
        stop = [call("request_input", "stop", message="Capture the next request.")]
        fixture.outputs = [stop]
        if proposal:
            fixture.outputs.insert(0, [call(proposal["tool"], "proposal",
                                            **{k: v for k, v in proposal.items() if k != "tool"})])
        command = [*cli, "resume", *binding, "--endpoint", fixture.endpoint(protocol),
                   "--api-key-env", "JG_REPLAY_KEY", "--max-runs", "1", "--max-tools", "32",
                   "--max-tokens", "42000", "--max-output-tokens", "6000", "--max-input-bytes", "32000"]
        with (out / "run.log").open("x") as output:
            result = subprocess.run(command, env=env, cwd=work, stdout=output,
                                    stderr=subprocess.STDOUT, timeout=40)
        expected_count = 2 if proposal else 1
        assert result.returncode == 1 and len(fixture.requests) == expected_count, (out / "run.log").read_text()
    assert migration.paths_and_patch(work)[1] == patch

    events = subprocess.check_output([*cli, "status", "--events"], env=env).splitlines()
    rows = [json.loads(event) for event in events]
    run = rows[-1]["run_id"]
    calls = [row["intent"]["call"] for row in rows
             if row["run_id"] == run and row["kind"] == "tool_started"]
    request, size = fixture.requests[0]
    payload = body_text(request)
    retries = [row["error"]["message"] for row in rows
               if row["run_id"] == run and row["kind"] == "model_finished" and row["error"]]
    if proposal:
        followup, followup_size = fixture.requests[1]
        return {
            "first_bytes": size,
            "retry_bytes": followup_size,
            "same_tool_choices": followup["tools"] == request["tools"],
            "executed_calls": calls,
            "recorded_errors": retries,
            "isolated_checkpoint_patch_unchanged": True,
        }
    parts = []
    for text in payload.splitlines():
        if not text.startswith("{"):
            continue
        try:
            value = json.loads(text)
        except json.JSONDecodeError:
            continue
        if isinstance(value, dict) and isinstance(value.get("task"), dict):
            parts.append(value)
    task = parts[0] if parts else {}
    reported_checks = task.get("observed_checks", [])
    (out / "task-projection.json").write_text(json.dumps(task, indent=2))
    instructions = request.get("system", request.get("instructions", ""))
    return {
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "wire_bytes": size,
        "runtime_calls": calls,
        "tools": [tool["name"] for tool in request["tools"]],
        "legacy_generated_command_footer": "Registered checks:" in task.get("task", {}).get("goal", ""),
        "executor_argv_in_task": any("argv" in c for c in task.get("task", {}).get("acceptance_criteria", [])),
        "current_behavior_failure_visible": any(c["criterion_id"] == "behavior" and c["matches_workspace"]
                                                and c["exit_code"] != 0 for c in reported_checks)
            or "unexpected argument '--run-id'" in task.get("current_behavior_and_cli_source", {}).get("failure", ""),
        "points_to_verify_id": "criterion_id in the task" in instructions,
        "cli_declaration_visible": "65 |     Status {" in payload,
        "cli_dispatch_visible": "200 |         Action::Status {" in payload,
        "unresolved_symbol_visible": "preview_match" in payload,
        "isolated_checkpoint_patch_unchanged": True,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "matrix", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--no-op", type=Path, required=True,
                        help="Extract the exact attempted no-op edit from the archived official receipt.")
    args = parser.parse_args()
    report = {}
    for name in BINDINGS:
        case = args.matrix / name
        before = capture(args.baseline, case, args.out / name / "baseline")
        after = capture(args.candidate, case, args.out / name / "candidate")
        report[name] = {"baseline": before, "candidate": after}
    (args.out / "metrics.json").write_text(json.dumps(report, indent=2))
    glm = report["glm-search"]
    assert glm["baseline"]["legacy_generated_command_footer"] and glm["baseline"]["executor_argv_in_task"], glm
    assert not glm["candidate"]["legacy_generated_command_footer"] and not glm["candidate"]["executor_argv_in_task"], glm
    assert glm["candidate"]["points_to_verify_id"] and glm["candidate"]["current_behavior_failure_visible"], glm
    gpt = report["openai-events"]["candidate"]
    assert gpt["wire_bytes"] < report["openai-events"]["baseline"]["wire_bytes"], gpt
    assert gpt["cli_declaration_visible"] and gpt["cli_dispatch_visible"] and gpt["current_behavior_failure_visible"], gpt
    assert "verify" not in gpt["tools"] and "search" not in gpt["tools"], gpt
    assert [c["tool"] for c in gpt["runtime_calls"]] == ["search", "read_file", "read_file"], gpt
    flash = report["deepseek-search"]["candidate"]
    assert flash["tools"] == ["edit_file"] and flash["unresolved_symbol_visible"], flash
    receipt = json.loads(args.no_op.read_text())
    noop, = [row["call"] for row in receipt["tools"] if row["call"]["tool"] == "edit_file"]
    assert all(edit["old"] == edit["new"] for edit in noop["edits"]), noop
    blocked = report["recorded_proposals"] = {}
    blocked["no_op_edit"] = capture(args.candidate, args.matrix / "deepseek-search",
                                    args.out / "no-op", proposal=noop)
    blocked["repeated_behavior_check"] = capture(args.candidate, args.matrix / "openai-events",
        args.out / "repeated-check", proposal={"tool": "verify", "criterion_id": "behavior"})
    flash_retry = blocked["no_op_edit"]
    assert flash_retry["same_tool_choices"] and not flash_retry["executed_calls"], flash_retry
    assert any("current file version is still valid" in msg for msg in flash_retry["recorded_errors"])
    gpt_retry = blocked["repeated_behavior_check"]
    assert gpt_retry["same_tool_choices"], gpt_retry
    assert not any(call["tool"] == "verify" for call in gpt_retry["executed_calls"])
    assert any("already been recorded" in msg for msg in gpt_retry["recorded_errors"])
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
