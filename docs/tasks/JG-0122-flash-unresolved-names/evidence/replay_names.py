#!/usr/bin/env python3
"""Capture the localized Flash compiler request against the unchanged failed candidate."""

import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0120-gpt-quality-preflight/evidence"))
from replay_preflight import ProtocolFixture, call, prepare_checkpoint, resume


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "case", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    checkpoint = prepare_checkpoint(args.case, args.out)
    with ProtocolFixture() as server:
        server.outputs = [[call("request_input", "stop", message="Record the compiler request.")]]
        events = resume(args.binary, checkpoint, args.case / "workspace",
                        args.out / "capture", "messages", server,
                        profile="deepseek-flash-messages-v19", max_tokens=32_000)
    [(request, size)] = server.requests
    body = json.dumps(request, ensure_ascii=False)
    current = events[-1]["run_id"]
    calls = [
        event["intent"]["call"] for event in events
        if event["run_id"] == current and event["kind"] == "tool_started"
    ]
    tools = [tool["name"] for tool in request.get("tools", [])]
    assert tools == ["edit_file"]
    assert "cannot find function" in body and "SEARCH_PREVIEW_LIMIT" in body
    assert len(calls) == 1 and calls[0]["path"] == "crates/jiguang-platform/src/tools.rs"
    assert calls[0]["start_line"] <= 405 and calls[0]["end_line"] >= 477
    print(json.dumps({"bytes": size, "tools": tools, "runtime_calls": calls,
                      "both_diagnostics_visible": True}, indent=2))


if __name__ == "__main__":
    main()
