#!/usr/bin/env python3
"""Capture the first decision on each unchanged checkpoint with a local fixture."""

import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def capture(binary, checkpoint, workspace, out, case):
    protocol, profile = {
        "flash": ("messages", "deepseek-flash-messages-v19"),
        "flash-type": ("messages", "deepseek-flash-messages-v19"),
        "flash-behavior": ("messages", "deepseek-flash-messages-v19"),
        "gpt": ("responses", "openai-responses-v9"),
    }[case]
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Capture the decision only.")]]
        events = resume(binary, checkpoint, workspace, out, protocol, fixture, profile=profile,
                        max_tokens=27000, extra_flags=("--max-output-tokens", "15000"))
    assert len(fixture.requests) == 1
    request, size = fixture.requests[0]
    body = json.dumps(request, ensure_ascii=False)
    tools = [tool["name"] for tool in request["tools"]]
    actions = [row["intent"]["call"] for row in events
               if row["kind"] == "tool_started" and row["run_id"] == events[-1]["run_id"]]
    if case == "flash-behavior":
        assert actions == [{"tool": "verify", "criterion_id": "behavior"}]
        proof = next(row["result"]["verification_evidence"] for row in events
                     if row["run_id"] == events[-1]["run_id"] and row["kind"] == "tool_finished"
                     and row["result"].get("verification_evidence"))
        assert proof["exit_code"] != 0 and proof["before"] == proof["after"]
        return {"case": case, "wired_request_bytes": size, "runtime_actions": actions,
                "behavior_exit_code": proof["exit_code"], "same_workspace": True}
    if case.startswith("flash"):
        assert tools == ["edit_file"]
        scope = request["tools"][0]["input_schema"]["properties"]["path"]["enum"]
        assert scope == ["crates/jiguang-platform/src/storage/sqlite.rs"]
        assert all(action["path"] in scope for action in actions)
        if case == "flash":
            assert len(actions) == 1 and "E0599" in body and "impl SqliteStore {" in body
            assert "related_source_observation" in body and "fn read(&self" in body
        else:
            assert "E0308" in body and "expected `Option<u32>`" in body and "read_page(" in body
    else:
        assert "edit_file" in tools and "read_file" not in tools
        assert "end -= ELLIPSIS.len();" in body and "version_id=" in body
        assert actions == []
    return {"case": case, "wire_bytes": size, "tools": tools, "runtime_actions": actions,
            "checkpoint_patch_sha256": json.loads((checkpoint / "receipt.json").read_text())["grade"]["patch_sha256"]}


if __name__ == "__main__":
    case, *args = sys.argv[1:]
    binary, checkpoint, workspace, out = [Path(arg).resolve() for arg in args]
    result = capture(binary, checkpoint, workspace, out, case)
    (out / "projection.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, ensure_ascii=False))
