#!/usr/bin/env python3
"""Replay the captured GPT creation and its receipt, then measure the final review."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
from replay import probe, seed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target", "recorded-events", "sources"):
        parser.add_argument("--" + name, type=lambda value: Path(value).resolve(),
                            default=probe.prior.ROOT if name == "sources" else None,
                            required=name != "sources")
    args = parser.parse_args()
    args.out.mkdir()
    fixture = probe.fixture(args.out)
    source = fixture.read_text()
    anchor = '"reservation-replay".into()'
    assert source.count(anchor) == 1
    step_anchor = "    run.budget.steps -= before.steps;"
    assert source.count(step_anchor) == 1
    source = source.replace(
        anchor, 'env::var("JIGUANG_PROBE_RUN_ID").unwrap_or_else(|_| "reservation-replay".into())')
    fixture.write_text(source.replace(step_anchor, """    if env::var_os("JIGUANG_PROBE_REVIEW_STEP").is_some() {
        run.budget.steps = 1;
    } else {
        run.budget.steps -= before.steps;
    }"""))
    binary = probe.prior.review.replay.build(args.sources, args.out / "harness", args.target,
                                             fixture)
    case = args.out / "case"
    seed(case, "openai", "events", 54)
    rows = list(map(json.loads, args.recorded_events.read_text().splitlines()))
    call, = (row["intent"]["call"] for row in rows
             if row["kind"] == "tool_started" and row["intent"]["call"]["tool"] == "write_file")
    receipt, = (row["usage"] for row in rows if row["kind"] == "model_finished" and row.get("usage"))
    env = os.environ.copy()
    for flag, value in (("JIGUANG_REPLAY_EDIT", call), ("JIGUANG_PROBE_USAGE", receipt)):
        file = args.out / (flag.lower() + ".json")
        file.write_text(json.dumps(value))
        env[flag] = str(file)
    command = [binary, case, "1"]
    creation = json.loads(subprocess.check_output(command, text=True, env=env, timeout=180))
    assert not creation["report"]["missing_criteria"]
    wire = args.out / "review-request.json"
    env["JIGUANG_PROBE_WIRE"] = str(wire)
    env["JIGUANG_PROBE_RUN_ID"] = "reservation-review"
    env["JIGUANG_PROBE_REVIEW_STEP"] = "1"
    for flag in ("JIGUANG_REPLAY_EDIT", "JIGUANG_PROBE_USAGE"):
        env.pop(flag)
    verdict = json.loads(subprocess.check_output(command, text=True, env=env, timeout=120))
    payload = json.loads(wire.read_text()) if wire.exists() else {}
    result = {
        "creation": creation, "verdict": verdict,
        "includes_full_diff": "Complete working-tree diff" in wire.read_text() if wire.exists() else False,
        "verdict_tool_count": len(payload.get("tools", [])),
    }
    (args.out / "closeout.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
