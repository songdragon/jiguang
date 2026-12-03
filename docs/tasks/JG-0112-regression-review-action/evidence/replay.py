#!/usr/bin/env python3
"""Replay a passing Flash checkpoint with a known weak regression assertion."""

import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def capture(binary, checkpoint, workspace, out):
    target = "crates/jiguang-cli/tests/event_pages.rs"
    status = json.loads((checkpoint / "status.json").read_bytes())
    assert not status["current_missing_criteria"]
    with ProtocolFixture() as fixture:
        fixture.outputs = [
            [{"type": "message", "content": [{"type": "output_text", "text": "I am done reviewing."}]}],
            [call("request_input", "stop", message="Stop after capturing the targeted retry.")],
        ]
        events = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=28_000,
                        extra_flags=("--max-steps", "2"))
    first, second = fixture.requests
    for request, _ in (first, second):
        [tool] = request["tools"]
        assert tool["name"] == "edit_file" and tool["input_schema"]["properties"]["path"]["enum"] == [target]
        body = "\n".join(block["text"] for message in request["messages"]
                         for block in message["content"] if block["type"] == "text")
        assert "assert!(fixture.ledger().exists() || !fixture.ledger().exists());" in body
        assert "fn ledger(&self)" in body and "version_id" in body
        assert "Working-tree diff" not in body
    latest = [row for row in events if row["run_id"] == events[-1]["run_id"]]
    errors = [row["error"] for row in latest if row["kind"] == "model_finished" and row["error"]]
    [error] = errors
    assert "self-negating regression assertion before finishing" in error["message"]
    actions = [row["intent"]["call"] for row in latest if row["kind"] == "tool_started"]
    assert actions == [{"tool": "read_file", "path": target, "start_line": 1, "end_line": 85}]
    return {"wire_bytes": [first[1], second[1]], "tool": "edit_file", "runtime_actions": actions,
            "premature_completion_rejected": True, "workspace_patch_unchanged": True}


if __name__ == "__main__":
    binary, checkpoint, workspace, out = [Path(arg).resolve() for arg in sys.argv[1:5]]
    result = capture(binary, checkpoint, workspace, out)
    (out / "projection.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result))
