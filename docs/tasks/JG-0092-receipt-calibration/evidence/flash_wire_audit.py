#!/usr/bin/env python3
"""Rebuild the actual pre-write requests locally and summarize their visible evidence."""

import argparse
from hashlib import sha256
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
SOURCE = TASKS / "JG-0067-prewrite-context-replay/evidence/replay.py"
SPEC = importlib.util.spec_from_file_location("prewrite_replay", SOURCE)
fixture = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fixture)


def size(value):
    return len(json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode())


def components(request):
    body = json.loads(request.read_bytes())
    parts = {"task_and_checks": 0, "project_instructions_within_task": 0,
             "versioned_source": 0, "tool_results": 0,
             "system": size(body["system"]), "tool_schemas": size(body["tools"])}
    for msg in body["messages"]:
        if msg["role"] != "user" or not isinstance(msg["content"], list):
            continue
        for block in msg["content"]:
            if block["type"] == "tool_result":
                parts["tool_results"] += size(block)
            elif block["type"] == "text":
                text = block["text"]
                if text.startswith('{"source_view":'):
                    parts["versioned_source"] += size(block)
                elif text.startswith(('{"task":', '{"baseline":')):
                    parts["task_and_checks"] += size(block)
                    parts["project_instructions_within_task"] += size(json.loads(text)["project_instructions"])
    return {"event_seq": int(request.stem), "request_bytes": request.stat().st_size,
            "components_bytes": parts}


def audit(runner, case, out):
    events, private = fixture.extract(case, out)
    wire = out / "wire"
    wire.mkdir()
    instructions = case / "workspace/AGENTS.md"
    subprocess.run([runner, events, private, wire, instructions], check=True, timeout=45)
    stats = fixture.analyze(out, wire, require_original_length=True)
    paths = sorted(wire.glob("*.json"), key=lambda item: int(item.stem))
    return {"audit_source_sha256": sha256(events.read_bytes()).hexdigest(),
            "visibility": stats, "requests": [components(item) for item in paths]}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner", type=Path, required=True)
    parser.add_argument("--case", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(audit(args.runner.resolve(), args.case.resolve(), args.out.resolve()), indent=2))
