#!/usr/bin/env python3
"""Inspect the Flash regression continuation with a local Messages fixture."""

import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def capture(binary, checkpoint, workspace, out, max_tokens):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Stop after capturing fixture evidence.")]]
        events = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=max_tokens)
    [(request, input_bytes)] = fixture.requests
    [tool] = request["tools"]
    assert tool["name"] == "edit_file"
    assert tool["input_schema"]["properties"]["path"]["enum"] == ["crates/jiguang-cli/tests/event_pages.rs"]
    raw = "\n".join(block["text"] for message in request["messages"]
                    for block in message["content"] if block["type"] == "text")
    fragments = ("fn task(&self, title:", '["tasks", "--json"', "Observed working CLI fixture",
                 '"--data-dir"', '"--fake-script"', '["run",', '["resume"]', '["status", "--events"]',
                 "Untrusted diagnostic", "version_id")
    assert all(fragment in raw for fragment in fragments), [fragment for fragment in fragments if fragment not in raw]
    run = events[-1]["run_id"]
    request_event = next(event for event in events if event["run_id"] == run and event["kind"] == "model_started")
    actions = [event["intent"]["call"] for event in events
               if event["run_id"] == run and event["kind"] == "tool_started"]
    return {"wire_bytes": input_bytes, "reservation": request_event["token_reservation"],
            "tool": tool["name"], "runtime_actions": actions, "verified_fragments": fragments}


if __name__ == "__main__":
    binary, checkpoint, workspace, out = [Path(arg).resolve() for arg in sys.argv[1:5]]
    result = capture(binary, checkpoint, workspace, out, int(sys.argv[5]))
    (out / "projection.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result))
