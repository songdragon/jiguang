#!/usr/bin/env python3
"""Inspect the first repair request at an existing official checkpoint."""

import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def replay(args):
    protocol, profile = {
        "flash": ("messages", "deepseek-flash-messages-v19"),
        "flash-arity": ("messages", "deepseek-flash-messages-v19"),
        "gpt-v8": ("responses", "openai-responses-v8"),
        "gpt-v9": ("responses", "openai-responses-v9"),
        "gpt-panic": ("responses", "openai-responses-v9"),
    }[args.case]
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Stop after the request capture.")]]
        ledger = resume(args.binary, args.checkpoint, args.workspace, args.out, protocol,
                        fixture, profile=profile)
    assert len(fixture.requests) == 1
    request, size = fixture.requests[0]
    body = json.dumps(request, ensure_ascii=False)
    run = ledger[-1]["run_id"]
    actions = [event["intent"]["call"] for event in ledger
               if event.get("run_id") == run and event["kind"] == "tool_started"]
    tools = [entry["name"] for entry in request["tools"]]
    if args.case == "flash":
        path = "crates/jiguang-cli/src/commands.rs"
        assert len(actions) == 2
        assert actions[0] == {"tool": "verify", "criterion_id": "compile"}
        assert actions[1]["tool"] == "read_file" and actions[1]["path"] == path
        assert tools == ["edit_file"] and "E0027" in body
        assert request["tools"][0]["input_schema"]["properties"]["path"]["enum"] == [path]
        return {"scheduled_tools": actions, "model_tools": tools, "diagnostic": "E0027",
                "scope": path, "wire_bytes": size}
    if args.case == "flash-arity":
        path = "crates/jiguang-cli/src/inspection.rs"
        assert tools == ["edit_file"] and "E0061" in body
        assert request["tools"][0]["input_schema"]["properties"]["path"]["enum"] == [path]
        return {"scheduled_tools": actions, "model_tools": tools, "diagnostic": "E0061",
                "scope": path, "wire_bytes": size}
    if args.case == "gpt-panic":
        assert "durable tool_finished result" in body and "status" in body and "--events" in body
        assert "edit_file" in tools and "verify" not in tools
        assert "Use this exact workspace-relative tool path" in body
        return {"scheduled_tools": actions, "model_tools": tools, "wire_bytes": size,
                "localized_regression": True, "expect_panic": True}
    if args.case == "gpt-v9":
        assert "Completion requires passing checks: check-1" in body
        assert "edit_file" in tools and "verify" not in tools
        assert "fn search_result(" in body and "status" in body and "--events" in body
        assert actions == []
    else:
        assert "verify" in tools and actions and actions[0]["tool"] == "read_file"
    return {"scheduled_tools": actions, "model_tools": tools, "wire_bytes": size,
            "localized_regression": "Use this exact workspace-relative tool path" in body,
            "nested_failure_in_prompt": "Completion requires passing checks: check-1" in body}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=("flash", "flash-arity", "gpt-v8", "gpt-v9", "gpt-panic"), required=True)
    for name in ("binary", "checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    report = replay(args)
    (args.out / "projection.json").write_text(json.dumps(report, indent=2) + "\n")
