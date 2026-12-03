#!/usr/bin/env python3
"""Capture closeout and behavior repair without calling either official provider."""

import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def capture(binary, checkpoint, workspace, out, case):
    protocol, profile, cap = {
        "flash": ("messages", "deepseek-flash-messages-v19", 27000),
        "gpt": ("responses", "openai-responses-v9", 6549),
        "gpt-context": ("responses", "openai-responses-v9", 8200),
        "flash-filter": ("messages", "deepseek-flash-messages-v19", 27000),
        "flash-regression": ("messages", "deepseek-flash-messages-v19", 27000),
    }[case]
    with ProtocolFixture() as fixture:
        if case.startswith("gpt"):
            stop = json.dumps({"outcome": "needs_input", "message": "Fixture stops at closeout."})
            fixture.outputs = [[{"type": "message", "content": [{"type": "output_text", "text": stop}]}]]
        else:
            fixture.outputs = [[call("request_input", "stop", message="Capture the repair before editing.")]]
        events = resume(binary, checkpoint, workspace, out, protocol, fixture,
                        profile=profile, max_tokens=cap)
    assert len(fixture.requests) == 1
    request, size = fixture.requests[0]
    body = json.dumps(request, ensure_ascii=False)
    new = [e for e in events if e["run_id"] == events[-1]["run_id"]]
    start = next(e for e in new if e["kind"] == "model_started")
    actions = [e["intent"]["call"] for e in new if e["kind"] == "tool_started"]
    if case.startswith("gpt"):
        assert start["contract_review"] and start["completion_only"] and not actions
        assert not request.get("tools") and "Exact settled review correction" in body
        assert "saturating_sub(LEADING_CONTEXT)" in body and "regression" in body
        if case == "gpt-context":
            assert "following_checked_source" in body
            assert "while !line.is_char_boundary(start)" in body and "start += 1;" in body
    elif case == "flash-regression":
        assert not actions
        assert [tool["name"] for tool in request["tools"]] == ["create_file"]
        assert "event_pages.rs" in body and "regression file is missing" in body
    else:
        assert [c["tool"] for c in actions] == ["verify", "read_file"]
        assert actions[0]["criterion_id"] == ("compile" if case == "flash-filter" else "behavior")
        assert actions[1]["path"] == "crates/jiguang-platform/src/storage/sqlite.rs"
        assert [tool["name"] for tool in request["tools"]] == ["edit_file"]
        diagnostic = "expected[:2]" if case == "flash-filter" else "out of range integral type conversion"
        assert diagnostic in body and "fn read_page(" in body
    return {"case": case, "wire_bytes": size, "runtime_actions": actions,
            "reservation": start.get("token_reservation"),
            "completion_only": start.get("completion_only", False)}


if __name__ == "__main__":
    case, *args = sys.argv[1:]
    binary, checkpoint, workspace, out = [Path(arg).resolve() for arg in args]
    result = capture(binary, checkpoint, workspace, out, case)
    (out / "projection.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, ensure_ascii=False))
