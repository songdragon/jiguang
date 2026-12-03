#!/usr/bin/env python3
"""Check that the truncated Flash checkpoint projects one complete fixture function."""

import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def capture(binary, checkpoint, workspace, out, terminal=False):
    prior = json.loads((checkpoint / "receipt.json").read_bytes())
    if terminal:
        assert not prior["grade"]["checks"]["regression"]
    else:
        assert prior["requests"][-1]["error"]["message"] == "Messages turn exceeded the output limit."
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Stop after inspecting fixture edit evidence.")]]
        events = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=20_000)
    (request, size), = fixture.requests
    [tool] = request["tools"]
    assert tool["name"] == "edit_lines"
    properties = tool["input_schema"]["properties"]
    [start], [end], [version] = (properties[key]["enum"] for key in ("start_line", "end_line", "version_id"))
    text = "\n".join(block["text"] for message in request["messages"]
                     for block in message["content"] if block["type"] == "text")
    failed = "The fake model script ran out of turns" if terminal else "Select a model with --model or a local script"
    fragments = (f"{start} |     fn task(&self", f"{end} |     }}", "[Observed fixture fields]",
                 'fs::write(&self.script', 'arg("--fake-script")', 'args(["status", "--json"])',
                 '["task"]["id"]', '"criterion_id":id', failed)
    for fragment in fragments:
        assert fragment in text, fragment
    assert "fn status(&self, task:" not in text
    run = events[-1]["run_id"]
    actions = [row["intent"]["call"] for row in events if row["run_id"] == run and row["kind"] == "tool_started"]
    return {"wire_bytes": size, "editable_function": [start, end], "version": version,
            "tools": [tool["name"]], "runtime_actions": actions, "verified_fragments": fragments,
            "prior_output_tokens": prior["requests"][-1]["usage"]["output_tokens"]}


def capture_format(binary, checkpoint, workspace, out):
    target = "crates/jiguang-platform/src/storage/sqlite.rs"
    prior_status = json.loads((checkpoint / "status.json").read_bytes())
    assert prior_status["current_missing_criteria"] == ["format"]
    with ProtocolFixture() as fixture:
        fixture.outputs = [
            [call("read_file", "observe-format", path=target, start_line=67, end_line=92)],
            [call("request_input", "stop", message="Stop after inspecting the remaining formatting repair.")],
        ]
        events = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=32_000,
                        extra_flags=("--max-steps", "2"))
    first, second = fixture.requests
    assert [tool["name"] for tool in first[0]["tools"]] == ["read_file"]
    assert {tool["name"] for tool in second[0]["tools"]} == {"edit_file", "verify"}, second[0]["tools"]
    joined = json.dumps(second[0], ensure_ascii=False)
    assert target in joined and "version_id" in joined and "query_map(params![task_id, after, run_id]" in joined
    run_id = events[-1]["run_id"]
    actions = [row["intent"]["call"] for row in events if row["run_id"] == run_id and row["kind"] == "tool_started"]
    assert actions == [{"tool": "read_file", "path": target, "start_line": 67, "end_line": 92}]
    return {"wire_bytes": [first[1], second[1]], "remaining_check": "format", "runtime_actions": actions}


if __name__ == "__main__":
    binary, checkpoint, workspace, out = [Path(arg).resolve() for arg in sys.argv[1:5]]
    result = (capture_format(binary, checkpoint, workspace, out) if "--format-followup" in sys.argv[5:]
              else capture(binary, checkpoint, workspace, out, terminal="--terminal" in sys.argv[5:]))
    (out / "projection.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result))
