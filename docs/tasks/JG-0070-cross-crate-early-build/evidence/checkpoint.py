#!/usr/bin/env python3
"""Use scripted writes to validate timing and rejection on the new cross-crate task."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
import grade
import live_pair

STALE = "Err(MissingReason::WorkspaceChanged)"
INCOMPLETE = "\n#[test]\nfn unfinished_test_target() { pending_helper(); }\n"


def model_tool(tool, **kwargs):
    return {"action": "tool", "call": {"tool": tool, **kwargs}}


def fixture(out, reference, runner, arm, scenario):
    grade.prepare(out, preflight=False)
    workspace = out / "workspace"
    paths, _ = grade.migration.paths_and_patch(reference)
    assert {grade.CORE, grade.TEST} <= {row[3:] for row in paths} <= grade.ALLOWED
    checks = [model_tool("verify", criterion_id=id_) for id_ in ("behavior", "compile", "quality")]
    actions = [checks[0]]
    for row in paths:
        name = row[3:]
        original = workspace / name
        contents = (reference / name).read_text()
        if name == grade.TEST and scenario == "incomplete":
            contents += INCOMPLETE
        if name == grade.CORE and scenario == "bug":
            assert contents.count(STALE) == 1
            contents = contents.replace(STALE, "Err(MissingReason::NotRun)")
        sha = live_pair.models.common.sha(original) if original.exists() else None
        actions.append(model_tool("write_file", path=name, contents=contents, expected_sha256=sha))
    # For incomplete builds, behavior produces a true pass followed by a missing compile proof.
    # For the core bug, the public behavioral check itself must refuse a stale wrong result.
    actions.extend([*checks, {"action": "finish", "message": "Candidate ready."},
                    {"action": "needs_input", "message": "A check is still failing."}])
    script = out / "fake.json"
    grade.write(script, actions)
    base = [runner, "--workspace", workspace, "--data-dir", out / "state"]
    command = [*base, "run", grade.GOAL.read_text(), "--fake-script", script,
               "--max-tools", "25", "--max-steps", "18", "--timeout", "300"]
    for check in grade.registered(out):
        command.extend(["--accept", json.dumps(check)])
    env = live_pair.models.common.local_env()
    env["HOME"] = os.environ["HOME"]
    if arm == "early":
        env[live_pair.FLAG] = "1"
    with (out / "run.log").open("w") as log:
        process = subprocess.run(command, cwd=workspace, env=env, stdout=log,
                                 stderr=subprocess.STDOUT, timeout=360)
    events = [json.loads(line) for line in grade.succeeded(grade.run(
        [*base, "status", "--events"], workspace)).splitlines()]
    status = json.loads(grade.succeeded(grade.run([*base, "status", "--json"], workspace)))
    result = grade.run([sys.executable, "-I", grade.HERE / "grade.py", "judge", "--case", out],
                       workspace, timeout=500)
    (out / "judge.log").write_text(result.stdout + result.stderr)
    independent = json.loads((out / "grade.json").read_text())
    assert not independent["pass"]
    assert process.returncode == 1 and status["outcome"] == "needs_input"
    writes, checks = live_pair.activity(events)
    behavior_rows = [row for row in checks if row["criterion"] == "behavior"]
    assert len(behavior_rows) == 2 and behavior_rows[0]["status"] == "error"
    assert behavior_rows[0]["seq"] < writes[0]["seq"] < behavior_rows[1]["seq"]
    fired = live_pair.MARK in (out / "run.log").read_text()
    if scenario == "incomplete":
        assert behavior_rows[1]["status"] == "ok"
        compile_rows = [row for row in checks if row["criterion"] == "compile"]
        first = compile_rows[0]
        assert first["status"] == "error" and "E0425" in first["compiler_codes"]
        assert first["snapshot"] == behavior_rows[1]["snapshot"] and first["same_snapshot"]
        assert fired == (arm == "early")
        if arm == "early":
            assert first["model_started"] == behavior_rows[1]["model_started"]
        else:
            assert first["model_started"] > behavior_rows[1]["model_started"]
        assert independent["checks"]["independent_behavior"] == 0
    else:
        assert behavior_rows[1]["status"] == "error" and not fired
        assert independent["checks"]["independent_behavior"] != 0
    receipt = {"arm": arm, "scenario": scenario, "early_check": fired, "outcome": status["outcome"],
               "checks": checks, "independent": independent}
    grade.write(out / "receipt.json", receipt)
    print(json.dumps(receipt, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--runner", type=Path, required=True)
    parser.add_argument("--arm", choices=("early", "control"), required=True)
    parser.add_argument("--scenario", choices=("incomplete", "bug"), required=True)
    a = parser.parse_args()
    fixture(a.out.resolve(), a.reference.resolve(), a.runner.resolve(), a.arm, a.scenario)


if __name__ == "__main__":
    main()
