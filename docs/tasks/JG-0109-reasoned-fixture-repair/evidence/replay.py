#!/usr/bin/env python3
"""Replay a recorded incomplete fixture edit against a disposable snapshot."""

import json
from hashlib import sha256
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def text(request):
    return "\n".join(block["text"] for message in request["messages"]
                     for block in message["content"] if block["type"] == "text")


def capture(binary, checkpoint, failed, out):
    workspace = out.with_name(out.name + "-workspace")
    shutil.copytree(failed / "workspace-before", workspace, symlinks=True)
    receipt = json.loads((failed / "receipt.json").read_bytes())
    proposals = [row["intent"]["call"] for line in (failed / "events.jsonl").read_text().splitlines()
                 if (row := json.loads(line)).get("run_id") == receipt["ledger"]["run"]
                 and row["kind"] == "tool_started" and row["intent"]["call"]["tool"] == "edit_file"]
    [proposal] = proposals
    with ProtocolFixture() as fixture:
        def replay_proposal():
            (request, _), = fixture.requests
            prompt = text(request)
            version = int(re.search(r"with version_id (\d+)", prompt)[1])
            fixture.outputs.insert(0, [call("edit_file", "replay-partial-edit", path=proposal["path"],
                                            version_id=version, edits=proposal["edits"])])

        fixture.on_first = replay_proposal
        fixture.outputs = []
        # The CLI selects its ledger using the canonical workspace path's digest.
        with TemporaryDirectory(dir=out.parent) as staging:
            checkpoint_copy = Path(staging)
            [original] = list((checkpoint / "state").iterdir())
            destination = checkpoint_copy / "state" / sha256(str(workspace).encode()).hexdigest()
            shutil.copytree(original, destination)
            shutil.copyfile(checkpoint / "status.json", checkpoint_copy / "status.json")
            (checkpoint_copy / "judge").symlink_to(checkpoint / "judge", target_is_directory=True)
            first_events = resume(binary, checkpoint_copy, workspace, out, "messages", fixture,
                                  profile="deepseek-flash-messages-v19", max_tokens=45_000,
                                  extra_flags=("--max-steps", "1", "--thinking", "enabled"))
        assert first_events[-1]["report"]["outcome"] == "budget_exhausted"
        status = subprocess.check_output([binary, "--workspace", workspace, "--data-dir", out / "state",
                                          "status", "--json"])
        (out / "status.json").write_bytes(status)
        (out / "judge").symlink_to(checkpoint / "judge", target_is_directory=True)
        fixture.outputs = [[call("request_input", "stop", message="Stop after inspecting retry context.")]]
        events = resume(binary, out, workspace, out.with_name(out.name + "-resume"), "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=45_000,
                        extra_flags=("--max-steps", "1", "--thinking", "enabled"))
    first, second = fixture.requests
    assert "fixture launch unchanged" in text(second[0])
    assert first[0]["thinking"]["type"] == second[0]["thinking"]["type"] == "enabled"
    run_ids = {first_events[-1]["run_id"], events[-1]["run_id"]}
    assert len(run_ids) == 2
    latest = [row for row in events if row["run_id"] in run_ids]
    errors = [row["error"] for row in latest if row["kind"] == "model_finished" and row["error"]]
    [error] = errors
    assert "fixture launch unchanged" in error["message"]
    assert not any(row["intent"]["call"]["tool"] == "edit_file" for row in latest
                   if row["kind"] == "tool_started")
    return {"recorded_run": receipt["ledger"]["run"], "wire_bytes": [first[1], second[1]],
            "reasoning": first[0]["thinking"]["type"], "error": error["message"],
            "workspace_patch_unchanged": True}


if __name__ == "__main__":
    binary, checkpoint, failed, out = [Path(arg).resolve() for arg in sys.argv[1:5]]
    result = capture(binary, checkpoint, failed, out)
    (out / "projection.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result))
