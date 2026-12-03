#!/usr/bin/env python3
"""Verify the first request from a format-only event pagination checkpoint."""

import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def capture(binary, checkpoint, workspace, out, exact=False):
    path = "crates/jiguang-platform/src/storage/sqlite.rs"
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Stop after capturing the formatting request.")]]
        events = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=20_000)
    (request, size), = fixture.requests
    [tool] = request["tools"]
    properties = tool["input_schema"]["properties"]
    if exact:
        assert tool["name"] == "edit_lines"
        assert properties["start_line"]["enum"] == [80] == properties["end_line"]["enum"]
        assert properties["new"]["enum"][0].count("\n") == 2
    else:
        assert tool["name"] == "edit_file" and properties["path"]["enum"] == [path]
    body = json.dumps(request)
    assert re.search(r"- +\.query_map", body) and re.search(r"\+ +\.query_map", body)
    assert "80 | " in body and "version_id" in body and path in body
    run = events[-1]["run_id"]
    actions = [row["intent"]["call"] for row in events if row["run_id"] == run and row["kind"] == "tool_started"]
    for read in actions:
        assert read["tool"] == "read_file" and read["path"] == path
        assert read["start_line"] <= 80 <= read["end_line"]
    return {"wire_bytes": size, "tools": [tool["name"]], "runtime_actions": actions,
            "has_exact_source_and_diagnostic": True}


def capture_review(binary, checkpoint, workspace, out):
    prior = json.loads((checkpoint / "status.json").read_bytes())
    assert not prior["current_missing_criteria"]
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Stop after inspecting the contract review.")]]
        events = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=36_000)
    (request, size), = fixture.requests
    text = "\n".join(block["text"] for message in request["messages"]
                     for block in message["content"] if block["type"] == "text")
    prefix, omitted = text.split("Omitted portion of the registered regression diff", 1)
    assertion = "assert!(fixture.ledger().exists() || !fixture.ledger().exists());"
    assert assertion not in prefix and assertion in omitted
    assert "missing fields cannot silently satisfy assertions" in request["system"]
    start = next(row for row in events if row["run_id"] == events[-1]["run_id"] and row["kind"] == "model_started")
    assert start["contract_review"]
    return {"wire_bytes": size, "contract_review": True, "omitted_assertion_visible": True,
            "tools": [tool["name"] for tool in request.get("tools", [])]}


if __name__ == "__main__":
    binary, checkpoint, workspace, out = [Path(arg).resolve() for arg in sys.argv[1:5]]
    if "--review" in sys.argv[5:]:
        result = capture_review(binary, checkpoint, workspace, out)
    else:
        result = capture(binary, checkpoint, workspace, out, exact="--exact" in sys.argv[5:])
    (out / "projection.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result))
