#!/usr/bin/env python3
"""Replay the two exact official checkpoints through local protocol fixtures."""
import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, resume


FILE = "crates/jiguang-core/src/tool_specs.rs"


def capture(binary, checkpoint, workspace, out, protocol, profile, cap):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Record the scoped request.")]]
        events = resume(binary, checkpoint, workspace, out, protocol, fixture, profile=profile,
                        max_tokens=cap, extra_flags=("--max-output-tokens", "6000"))
    ((request, size),) = fixture.requests
    run = events[-1]["run_id"]
    start, = [event for event in events if event["kind"] == "model_started" and event["run_id"] == run]
    tools = {tool["name"]: tool.get("parameters", tool.get("input_schema")) for tool in request["tools"]}
    return body_text(request).replace('\\"', '"'), tools, {
        "wire_bytes": size, "reservation": start["token_reservation"],
        "contract_review": start.get("contract_review", False), "checkpoint_patch_unchanged": True,
    }


def gpt(args):
    body, tools, info = capture(args.binary, args.gpt, args.gpt_workspace, args.out / "openai",
                               "responses", "openai-responses-v9", 11000)
    assert info["contract_review"] and "Search tracked and non-ignored files for a single literal" in body, info
    assert set(tools) == {"read_file", "edit_file", "request_input"}, tools
    paths = {name: tools[name]["properties"]["path"]["enum"] for name in ("read_file", "edit_file")}
    assert all(value == [FILE] for value in paths.values()), paths
    return info | {"tool_path_scopes": paths, "current_description_visible": True}


def flash(args):
    body, tools, info = capture(args.binary, args.flash, args.flash_workspace, args.out / "deepseek",
                               "messages", "deepseek-flash-messages-v19", 12500)
    assert not info["contract_review"] and set(tools) == {"edit_lines"}, tools
    assert "missing required argument" in body and "--verify" in body, body
    assert '["run", "Accept age 18", "--accept"' in body and 'fn run(&self' in body, body
    fields = tools["edit_lines"]["properties"]
    line_range = [fields["start_line"]["enum"][0], fields["end_line"]["enum"][0]]
    assert line_range[0] <= 54 <= line_range[1], line_range
    estimated_input = (info["wire_bytes"] + 1) // 2 + 128
    assert estimated_input + 768 <= 6088, info
    return info | {"editable_line_range": line_range, "observed_cli_acceptance_visible": True,
                   "estimate_with_official_flash_adapter": estimated_input}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "gpt", "gpt-workspace", "flash", "flash-workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    report = {"openai": gpt(args), "deepseek": flash(args)}
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
