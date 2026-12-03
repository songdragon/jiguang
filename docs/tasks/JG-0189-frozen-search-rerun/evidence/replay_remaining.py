#!/usr/bin/env python3
"""Capture each next native request at its cold terminal snapshot and remaining budget."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
ROOT = TASKS.parents[1]
BASE = TASKS / "JG-0168-cold-budget-calibration/evidence"
spec = spec_from_file_location("budget_replay", BASE / "replay.py")
prior = module_from_spec(spec)
spec.loader.exec_module(prior)


def checkpoint_after_truncation(events):
    rows = [json.loads(line) for line in events.splitlines()]
    end = next(i for i, row in enumerate(rows)
               if (row.get("error") or {}).get("kind") == "output_limit") + 1
    report = rows[-1]["report"].copy()
    truncated = rows[:end]
    report.update(outcome="budget_exhausted", message="Offline checkpoint after output truncation.",
                  steps=sum(row["kind"] == "model_started" for row in truncated),
                  known_tokens=sum(sum((row.get("usage") or {}).values())
                                   for row in truncated if row["kind"] == "model_finished"))
    truncated.append({**rows[-1], "seq": end + 1, "report": report})
    return "".join(json.dumps(row) + "\n" for row in truncated)


def replay(binary, source, case, checkpoint=False):
    prior.checkpoint.prior.bench.prepare("search", case)
    patch = source / "candidate.diff"
    if patch.stat().st_size:
        subprocess.run(["git", "apply", patch], cwd=case / "workspace", check=True)
    old = (source / "task.txt").read_text().splitlines()[0].split()[-1].removesuffix(".")
    events = (source / "events.jsonl").read_text().replace(str(Path(old).parent), str(case))
    events = events.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    events = events.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    if checkpoint:
        assert not patch.stat().st_size
        events = checkpoint_after_truncation(events)
    tape = case / "seed.jsonl"
    tape.write_text(events)
    prior.checkpoint.install_cli_checkpoint(case, tape)
    capture = subprocess.check_output([binary, case, "1"], text=True, timeout=80)
    return json.loads(capture)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("archive", "out", "target"):
        parser.add_argument("--" + key, type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--sources", type=lambda value: Path(value).resolve(), default=ROOT)
    args = parser.parse_args()
    args.out.mkdir()
    binary = prior.build(args.sources, args.out / "harness", args.target, BASE / "prepare_request.rs")
    result = {}
    for name in ("openai-search", "deepseek-search", "glm-search"):
        result[name] = replay(binary, args.archive / name, args.out / name)
    result["flash-after-truncation"] = replay(
        binary, args.archive / "deepseek-search", args.out / "flash-after-truncation", checkpoint=True)
    print(json.dumps(result, indent=2))
