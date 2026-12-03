#!/usr/bin/env python3
"""Replay settled V8 requests with both presentation profiles and record aggregate evidence."""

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


def task_facts(body):
    for message in body["messages"]:
        if message["role"] != "user":
            continue
        for block in message["content"]:
            if block["type"] == "text" and block["text"].startswith(('{"task":', '{"baseline":')):
                return block["text"]
    raise AssertionError("ordinary request lacks task facts")


def compare(runner, case, out):
    events, private = fixture.extract(case, out)
    instructions = case / "workspace/AGENTS.md"
    report = {"source_events_sha256": sha256(events.read_bytes()).hexdigest()}
    for label, project in (("v8", False), ("v9", True)):
        wire = out / label
        wire.mkdir(mode=0o700)
        env = os.environ.copy()
        env.pop("JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH", None)
        env.pop("JIGUANG_DIAGNOSTIC_PROJECT_FLASH", None)
        if project:
            env["JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH"] = "1"
            env["JIGUANG_DIAGNOSTIC_PROJECT_FLASH"] = "1"
        subprocess.run([runner, events, private, wire, instructions], env=env, check=True, timeout=45)
        visibility = fixture.analyze(out, wire, require_original_length=not project)
        del visibility["label"]
        requests = []
        for path in sorted(wire.glob("*.json"), key=lambda item: int(item.stem)):
            body = json.loads(path.read_bytes())
            requests.append({
                "seq": int(path.stem),
                "wire_bytes": path.stat().st_size,
                "task_facts_bytes": len(task_facts(body).encode()),
                "output_allowance": body["max_tokens"],
            })
        report[label] = {"visibility": visibility, "requests": requests}
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner", type=Path, required=True)
    parser.add_argument("--case", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(compare(args.runner.resolve(), args.case.resolve(), args.out.resolve()), indent=2))
