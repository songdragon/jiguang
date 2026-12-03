#!/usr/bin/env python3
"""Compare first-edit budgets and source visibility for settled Flash cases."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
SPEC = spec_from_file_location(
    "prewrite_replay", TASKS / "JG-0067-prewrite-context-replay/evidence/replay.py"
)
fixture = module_from_spec(SPEC)
SPEC.loader.exec_module(fixture)
FLAGS = (
    "JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH",
    "JIGUANG_DIAGNOSTIC_FIRST_EDIT",
    "JIGUANG_DIAGNOSTIC_CALIBRATION_WIRE",
)


def run(runner, case, out):
    events, private = fixture.extract(case, out)
    instructions = case / "workspace/AGENTS.md"
    actual = out / "actual"
    report = {"source_events_sha256": sha256(events.read_bytes()).hexdigest()}
    for mode in ("actual", "first_edit"):
        wire = out / mode
        wire.mkdir(mode=0o700)
        env = {key: value for key, value in os.environ.items() if key not in FLAGS}
        if mode == "first_edit":
            env.update(dict(zip(FLAGS, ("1", "1", str(actual)), strict=True)))
        subprocess.run([runner, events, private, wire, instructions], env=env, check=True, timeout=45)
        visibility = fixture.analyze(out, wire, require_original_length=(mode == "actual"))
        del visibility["label"]
        requests = []
        for path in sorted(wire.glob("*.json"), key=lambda file: int(file.stem)):
            body = json.loads(path.read_bytes())
            requests.append({
                "seq": int(path.stem),
                "wire_bytes": path.stat().st_size,
                "reserved_output": body["max_tokens"],
                "first_edit_hint": any(
                    block.get("type") == "text"
                    and block["text"].startswith("Work on one small required change now")
                    for item in body["messages"] if item["role"] == "user"
                    for block in item["content"]
                ),
            })
        report[mode] = {"visibility": visibility, "requests": requests}
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--v8-case", type=Path, required=True)
    parser.add_argument("--v9-case", type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(mode=0o700)
    print(json.dumps({
        label: run(args.runner.resolve(), case.resolve(), out / label)
        for label, case in (("v8_trace", args.v8_case), ("v9_trace", args.v9_case))
    }, indent=2))
