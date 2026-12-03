#!/usr/bin/env python3
"""Compare the first resumed request on the recorded incomplete GPT patch."""

import argparse
import json
from pathlib import Path
import shutil
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, resume


def capture(binary, checkpoint, workspace, out):
    with ProtocolFixture() as server:
        server.outputs = [[call("request_input", "stop", message="Record the next prompt.")]]
        events = resume(binary, checkpoint, workspace, out, "responses", server,
                        profile="openai-responses-v9", max_tokens=32_000)
    [(request, size)] = server.requests
    current = events[-1]["run_id"]
    body = json.dumps(request, ensure_ascii=False)
    return {
        "bytes": size,
        "tools": [tool["name"] for tool in request.get("tools", [])],
        "runtime_calls": [
            event["intent"]["call"] for event in events
            if event["run_id"] == current and event["kind"] == "tool_started"
        ],
        "version_diagnostic_visible": "this item is stable since" in body,
        "incompatible_api_source_visible": "floor_char_boundary" in body,
    }


def prepare_checkpoint(case, out):
    checkpoint = out / "checkpoint"
    (checkpoint / "judge").mkdir(parents=True)
    shutil.copyfile(case / "candidate.diff", checkpoint / "judge/candidate.diff")
    shutil.copyfile(case / "status.json", checkpoint / "status.json")
    shutil.copytree(case / "state", checkpoint / "state")
    return checkpoint


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "case", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    checkpoint = prepare_checkpoint(args.case, args.out)
    workspace = args.case / "workspace"
    before = capture(args.baseline, checkpoint, workspace, args.out / "baseline")
    after = capture(args.candidate, checkpoint, workspace, args.out / "candidate")
    assert not before["version_diagnostic_visible"], before
    assert after["version_diagnostic_visible"] and after["incompatible_api_source_visible"], after
    assert after["runtime_calls"][0] == {"tool": "verify", "criterion_id": "quality"}, after
    assert after["runtime_calls"][1]["tool"] == "read_file", after
    assert after["tools"] == ["edit_file"], after
    print(json.dumps({"baseline": before, "candidate": after}, indent=2))


if __name__ == "__main__":
    main()
