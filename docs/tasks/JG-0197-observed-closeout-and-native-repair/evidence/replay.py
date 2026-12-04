#!/usr/bin/env python3
"""Replay the paid paging repair and inspect the next closeout without spending quota."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PREVIOUS = TASKS / "JG-0196-repair-and-closeout/evidence"
spec = spec_from_file_location("bounded_repair", PREVIOUS / "replay.py")
prior = module_from_spec(spec)
spec.loader.exec_module(prior)
probe = prior.probe


def fixture(out):
    path = probe.fixture(out)
    source = path.read_text()
    edits = {
        '    let mut tools = WorkspaceTools {': (
            '    let grants = run.granted_commands.clone();\n    let mut tools = WorkspaceTools {'),
        '        grants: &[],': '        grants: &grants,',
        '    run.budget.steps -= before.steps;': '    run.budget.steps = 1;',
    }
    for old, new in edits.items():
        assert source.count(old) == 1, old
        source = source.replace(old, new)
    path.write_text(source)
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("out", "target", "gpt-case", "sources"):
        parser.add_argument("--" + flag, type=lambda value: Path(value).resolve(),
                            required=flag != "sources", default=probe.prior.ROOT if flag == "sources" else None)
    args = parser.parse_args()
    args.out.mkdir()
    binary = probe.prior.review.replay.build(args.sources, args.out / "harness", args.target,
                                             fixture(args.out))
    case = args.out / "case"
    prior.seed(case, "events", {
        "root": args.gpt_case, "tapes": [args.gpt_case / "seed.jsonl"],
        "patch": prior.PRIOR / "observed-fixture/openai-events/candidate.diff",
    }, args.gpt_case)
    actual = [json.loads(line.replace(str(args.gpt_case), str(case))) for line in
              (args.gpt_case / "events.jsonl").read_text().splitlines()]
    run, = (item["run"] for item in actual if item["kind"] == "run_started")
    run["budget"]["steps"] = 1
    run["id"] = "observed-repair"
    call, = (item["intent"]["call"] for item in actual
             if item["kind"] == "tool_started" and item["intent"]["call"]["tool"] == "edit_file")
    receipt, = (item["usage"] for item in actual if item["kind"] == "model_finished" and item.get("usage"))
    env = os.environ.copy()
    for flag, value in (("JIGUANG_PROBE_RUN", run), ("JIGUANG_REPLAY_EDIT", call),
                        ("JIGUANG_PROBE_USAGE", receipt)):
        file = args.out / (flag.lower() + ".json")
        file.write_text(json.dumps(value))
        env[flag] = str(file)
    command = [binary, case, "1"]
    repair = json.loads(subprocess.check_output(command, env=env, text=True, timeout=250))
    assert not repair["report"]["missing_criteria"], repair["report"]
    for flag in ("JIGUANG_PROBE_RUN", "JIGUANG_REPLAY_EDIT", "JIGUANG_PROBE_USAGE"):
        env.pop(flag)
    wire = args.out / "closeout-request.json"
    env["JIGUANG_PROBE_WIRE"] = str(wire)
    closeout = json.loads(subprocess.check_output(command, env=env, text=True, timeout=100))
    payload = wire.read_text() if wire.exists() else ""
    result = {
        "repair": repair, "closeout": closeout,
        "includes_unchanged_format_proof": "Formatter left the workspace unchanged" in payload,
        "includes_full_diff": "Complete working-tree diff" in payload,
        "tool_count": len(json.loads(payload).get("tools", [])) if payload else None,
    }
    (args.out / "replay.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
