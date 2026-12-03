#!/usr/bin/env python3
"""Replay the observed call move and placeholder definition against the current evidence."""

import argparse
import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[4]
TASKS = ROOT / "docs/tasks"
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, resume

TARGET = "crates/jiguang-platform/src/tools.rs"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "checkpoint", "workspace", "out", "receipt"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    options = parser.parse_args()
    receipt = json.loads(options.receipt.read_text())
    edit = next(row["call"] for row in reversed(receipt["tools"])
                if row["call"]["tool"] == "edit_file")
    source = (options.workspace / TARGET).read_text()
    _, attempt = next((n, line) for n, line in enumerate(source.splitlines(), 1)
                      if "let preview = preview_search_match(" in line)
    assert "fn unused_placeholder() {}" in edit["edits"][0]["new"]
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Checkpoint validated.")]]

        def propose():
            request, _ = fixture.requests[0]
            version = int(re.search(r'"version_id":(\d+)', body_text(request)).group(1))
            fixture.outputs.insert(0, [call("edit_file", "placeholder", path=TARGET,
                version_id=version, edits=[dict(old=attempt, new=attempt +
                    "\n                fn another_unused_placeholder() {}")])])

        fixture.on_first = propose
        events = resume(options.binary, options.checkpoint, options.workspace, options.out,
                        "messages", fixture, profile="deepseek-flash-messages-v19", max_tokens=44000,
                        extra_flags=("--thinking","enabled","--max-output-tokens","2048"))
    assert len(fixture.requests) == 2
    current = [row for row in events if row["run_id"] == events[-1]["run_id"]]
    errors = [row["error"]["message"] for row in current
              if row["kind"] == "model_finished" and row["error"]]
    writes = [row for row in current if row["kind"] == "tool_started"
              and row["intent"]["call"]["tool"] == "edit_file"]
    assert not writes and any("missing name" in error for error in errors), errors
    tools = [tool["name"] for tool in fixture.requests[1][0]["tools"]]
    assert tools == ["edit_file"]
    print(json.dumps(dict(request_bytes=[size for _,size in fixture.requests], errors=errors,
                          wrote=False, same_repair_tool=True), indent=2))


if __name__ == "__main__":
    main()
