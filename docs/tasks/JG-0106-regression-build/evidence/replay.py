#!/usr/bin/env python3
"""Inspect Flash repair requests without provider calls."""

import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def capture(binary, checkpoint, workspace, out, *, fixture_failure=False, cli_grammar=False,
            quality=False):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Stop after capturing the scoped request.")]]
        events = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v19", max_tokens=27000)
    assert len(fixture.requests) == 1
    request, size = fixture.requests[0]
    tools = request["tools"]
    [tool] = tools
    assert tool["name"] == "edit_file"
    paths = tool["input_schema"]["properties"]["path"]["enum"]
    body = json.dumps(request, ensure_ascii=False)
    run = events[-1]["run_id"]
    actions = [row["intent"]["call"] for row in events
               if row["run_id"] == run and row["kind"] == "tool_started"]
    if quality:
        assert actions[0] == {"tool": "verify", "criterion_id": "quality"}
        assert set(paths) == {"crates/jiguang-cli/src/inspection.rs", "crates/jiguang-cli/src/commands.rs"}
        assert {action["path"] for action in actions[1:] if action["tool"] == "read_file"} == set(paths)
        assert "too many arguments" in body and "inspection::status(" in body and "version_id" in body
        return {"wire_bytes": size, "tools": [tool["name"]], "runtime_actions": actions,
                "paired_paths": paths, "lint_diagnostic_and_caller_visible": True}
    assert paths == ["crates/jiguang-cli/tests/event_pages.rs"]
    assert "version_id" in body and "CARGO_BIN_EXE_jiguang" in body
    if fixture_failure:
        assert ("unrecognized subcommand" in body or "unexpected argument" in body)
        assert "--fake-script" in body and "--data-dir" in body
        if cli_grammar:
            assert "Observed CLI command declarations" in body and "Start a coding task" in body
            assert "List recently updated tasks" in body
    else:
        assert "placeholder" in body and "found `<eof>`" in body and "integration_example" in body
    example = {"tool": "read_file", "path": "crates/jiguang-cli/tests/completion_contract.rs",
               "start_line": 1, "end_line": 125 if fixture_failure else 85}
    if not cli_grammar:
        assert actions[-1] == example
    if fixture_failure:
        assert any(row.get("path") == "crates/jiguang-cli/tests/event_pages.rs" for row in actions)
    else:
        assert actions == [example]
    return {"wire_bytes": size, "tools": [entry["name"] for entry in tools],
            "runtime_actions": actions, "fixture_example_visible": True}


if __name__ == "__main__":
    binary, checkpoint, workspace, out = [Path(arg).resolve() for arg in sys.argv[1:5]]
    result = capture(binary, checkpoint, workspace, out, fixture_failure="--fixture-failure" in sys.argv[5:],
                     cli_grammar="--cli-grammar" in sys.argv[5:], quality="--quality" in sys.argv[5:])
    (out / "projection.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, ensure_ascii=False))
