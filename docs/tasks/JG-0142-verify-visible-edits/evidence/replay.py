#!/usr/bin/env python3
"""Replay the recorded GLM patch and inspect Flash's companion-file evidence."""

import argparse
from contextlib import contextmanager
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
replay_path = TASKS / "JG-0141-preflight-edit-evidence/evidence/replay.py"
spec = spec_from_file_location("preflight_replay", replay_path)
preflight_replay = module_from_spec(spec)
spec.loader.exec_module(preflight_replay)
BINDINGS = preflight_replay.BINDINGS
ProtocolFixture = preflight_replay.ProtocolFixture
call = preflight_replay.call
capture = preflight_replay.capture
migration = preflight_replay.migration


@contextmanager
def replay_workspace(workspace, checkpoint, out):
    """Keep the original worktree and use its physical path for recorded verifier arguments."""
    reference = checkpoint / "judge/workspace"
    original = migration.paths_and_patch(workspace)
    paths, patch = migration.paths_and_patch(reference)
    assert patch.encode() == (checkpoint / "judge/candidate.diff").read_bytes()
    assert migration.git(workspace, "rev-parse", "HEAD") == migration.git(reference, "rev-parse", "HEAD")
    assert original[0] == paths, (original[0], paths)
    saved = workspace.with_name("workspace-jg142-saved")
    assert not saved.exists()
    workspace.rename(saved)
    try:
        shutil.copytree(saved, workspace, symlinks=True)
        for row in paths:
            name = row[3:]
            source, target = reference / name, workspace / name
            assert source.is_file() and target.is_file() and not target.is_symlink()
            target.write_bytes(source.read_bytes())
        assert migration.paths_and_patch(workspace) == (paths, patch)
        yield
    finally:
        if workspace.exists():
            shutil.move(workspace, out)
        saved.rename(workspace)
    assert migration.paths_and_patch(workspace) == original


def replay_bad_patch(binary, workspace, checkpoint, out, recorded):
    out.mkdir()
    original_patch = (checkpoint / "judge/candidate.diff").read_bytes()
    with replay_workspace(workspace, checkpoint, out / "workspace"):
        shutil.copytree(checkpoint / "state", out / "state")
        env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
        env["JG_VISIBLE_REPLAY_KEY"] = "loopback"
        cli = [binary, "--workspace", workspace, "--data-dir", out / "state"]
        provider, protocol, model, profile, _ = BINDINGS["glm-search"]
        with ProtocolFixture() as fixture:
            fixture.outputs = [[call("apply_patch", "recorded-bad-patch", edits=recorded["edits"])]]
            with (out / "run.log").open("x") as log:
                subprocess.run([*cli, "resume", "--provider", provider, "--protocol", protocol,
                                "--model", model, "--profile", profile, "--endpoint", fixture.endpoint(protocol),
                                "--api-key-env", "JG_VISIBLE_REPLAY_KEY", "--max-runs", "1", "--max-steps", "1",
                                "--max-tokens", "50000", "--max-output-tokens", "4500"],
                               env=env, cwd=workspace, stdout=log, stderr=subprocess.STDOUT, timeout=60)
        assert len(fixture.requests) == 1, (out / "run.log").read_text()
        events = list(map(json.loads, subprocess.check_output(
            [*cli, "status", "--events"], cwd=workspace, env=env).splitlines()))
        run_id = events[-1]["run_id"]
        run = [event for event in events if event["run_id"] == run_id]
        errors = [event["error"] for event in run if event["kind"] == "model_finished" and event["error"]]
        patch = migration.paths_and_patch(workspace)[1].encode()
        return dict(input_bytes=fixture.requests[0][1],
                    saved_tool_started=any(event["kind"] == "tool_started"
                                           and event["intent"]["call"]["tool"] == "apply_patch" for event in run),
                    patch_changed=patch != original_patch, errors=errors)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "glm-parent", "glm-recorded", "flash-parent", "matrix", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    glm_rows = list(map(json.loads, (args.glm_recorded / "events.jsonl").read_text().splitlines()))
    last_run = glm_rows[-1]["run_id"]
    [recorded] = [row["intent"]["call"] for row in glm_rows if row["run_id"] == last_run
                  and row["kind"] == "tool_started" and row["intent"]["call"]["tool"] == "apply_patch"]
    report = {}
    for label, binary in (("baseline", args.baseline), ("candidate", args.candidate)):
        report[label] = dict(
            binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
            glm=replay_bad_patch(binary, args.matrix / "glm-search/workspace", args.glm_parent,
                                 args.out / f"{label}-glm", recorded),
            flash=capture(binary, args.matrix / "deepseek-search/workspace", args.flash_parent,
                          args.out / f"{label}-flash", "deepseek-search"),
        )
    print(json.dumps(report, indent=2))
    before, after = (report[label]["glm"] for label in ("baseline", "candidate"))
    assert before["saved_tool_started"] and before["patch_changed"], before
    assert not after["saved_tool_started"] and not after["patch_changed"], after
    assert any("one continuous range" in error["message"] for error in after["errors"]), after
    flash = report["candidate"]["flash"]
    assert 26 in flash["source"]["crates/jiguang-core/src/tool_specs.rs"]["lines"], flash
    assert {50, 64, 513} <= set(flash["source"]["crates/jiguang-platform/src/tools.rs"]["lines"]), flash
    assert set(flash["tools"]) == {"edit_file", "request_input"}, flash


if __name__ == "__main__":
    main()
