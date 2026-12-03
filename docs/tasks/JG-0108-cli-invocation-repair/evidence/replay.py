#!/usr/bin/env python3
"""Replay a rejected CLI fixture proposal without changing the paid checkpoint."""

import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def text(request):
    return "\n".join(block["text"] for message in request["messages"]
                     for block in message["content"] if block["type"] == "text")


def capture(binary, checkpoint, workspace, out):
    target = "crates/jiguang-cli/tests/event_pages.rs"
    invocation = next(line for line in (workspace / target).read_text().splitlines()
                      if '.args(["add", title,' in line)
    with ProtocolFixture() as fixture:
        def reply_to_first_request():
            (request, _), = fixture.requests
            prompt = text(request)
            version = int(re.search(r"with version_id (\d+)", prompt)[1])
            assert invocation in prompt
            retry = call("edit_file", "retry-rejected-invocation", path=target, version_id=version,
                         edits=[{"old": invocation, "new": invocation.replace('title, ', '"new-title", ')}])
            fixture.outputs.insert(0, [retry])

        fixture.on_first = reply_to_first_request
        fixture.outputs = [[call("request_input", "stop", message="Stop after inspecting retry context.")]]
        events = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=45_000,
                        extra_flags=("--max-steps", "2"))
    first, second = fixture.requests
    for item in ("unrecognized subcommand 'add'", "Observed CLI command declarations",
                 "Observed working CLI fixture", 'use the observed `run`', '["resume"]',
                 '["status", "--events"]'):
        assert item in text(first[0]), item
    assert "The proposed fixture still calls the subcommand rejected" in text(second[0])
    latest = [event for event in events if event["run_id"] == events[-1]["run_id"]]
    errors = [event["error"] for event in latest if event["kind"] == "model_finished" and event["error"]]
    [error] = errors
    assert error["kind"] == "invalid_output" and "subcommand rejected" in error["message"]
    assert not any(event["intent"]["call"]["tool"] == "edit_file" for event in latest
                   if event["kind"] == "tool_started")
    return {"wire_bytes": [first[1], second[1]], "validation_error": error["message"],
            "retry_includes_error": True, "workspace_patch_unchanged": True}


def capture_missing_model(binary, checkpoint, workspace, out):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Stop after inspecting fixture setup.")]]
        events = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=27_000)
    (request, size), = fixture.requests
    [tool] = request["tools"]
    assert tool["name"] == "edit_file"
    contents = text(request)
    fragments = ("Select a model with --model or a local script", "The failed invocation omitted the fake model",
                 "fs::write(&self.script", 'arg("--fake-script")', 'args(["status", "--json"])',
                 '"criterion_id":id', 'args(["run", title, "--accept", &accept])')
    for item in fragments:
        assert item in contents, item
    start = next(event for event in events if event["run_id"] == events[-1]["run_id"]
                 and event["kind"] == "model_started")
    return {"wire_bytes": size, "reservation": start["token_reservation"],
            "verified_fragments": fragments, "workspace_patch_unchanged": True}


if __name__ == "__main__":
    binary, checkpoint, workspace, out = [Path(arg).resolve() for arg in sys.argv[1:5]]
    project = capture_missing_model if "--missing-model" in sys.argv[5:] else capture
    result = project(binary, checkpoint, workspace, out)
    (out / "projection.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result))
