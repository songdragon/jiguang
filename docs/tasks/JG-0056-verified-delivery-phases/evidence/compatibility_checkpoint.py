#!/usr/bin/env python3
"""Compare compatibility work from the same verified behavior patch."""

import argparse
import json
import os
from pathlib import Path
import sys

sys.dont_write_bytecode = True
from staged_tasks import bench, run_stage, stage_goals

HERE = Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--runner", type=Path, required=True)
    parser.add_argument("--probe", action="store_true")
    args = parser.parse_args()
    out = args.out.resolve()
    runner = args.runner.resolve(strict=True)
    baseline = args.baseline.resolve(strict=True)
    bench.prepare(out, baseline, argument_diagnostics=True)
    workspace = out / "workspace"
    checkpoint = json.loads((HERE / "behavior-checkpoint.json").read_text())
    assert checkpoint["accepted"] and checkpoint["verified_criteria"] == ["behavior"]
    patch = HERE / "behavior-checkpoint.diff"
    bench.succeeded(bench.run(["git", "apply", "--check", patch], workspace))
    bench.succeeded(bench.run(["git", "apply", patch], workspace))
    env = bench.local_env()
    env["HOME"] = os.environ["HOME"]
    credential = bench.KEYS["deepseek"]
    env[credential] = os.environ[credential]
    stages = []
    previous = checkpoint["current_snapshot"]
    for number, phase in enumerate(stage_goals()[1:], 2):
        receipt = run_stage(out, baseline, runner, "deepseek", env, number, phase,
                            probe_compatibility=args.probe)
        assert receipt["initial_snapshot"] == previous, "Checkpoint snapshot changed."
        stages.append(receipt)
        if not receipt["accepted"]:
            break
        previous = receipt["current_snapshot"]

    grade = bench.judge(out, baseline)
    delivered = len(stages) == 2 and all(stage["accepted"] for stage in stages) and grade["pass"]
    result = {
        "initial_snapshot": checkpoint["current_snapshot"],
        "patch_sha256": bench.sha(patch),
        "runner_sha256": bench.sha(runner),
        "automatic_probe": args.probe,
        "remaining_stages": stages, "grade": grade,
        "remaining_stages_delivered": delivered,
    }
    bench.write_json(out / "checkpoint-receipt.json", result)
    print(json.dumps(result, indent=2))
    return 0 if delivered else 1


if __name__ == "__main__":
    sys.exit(main())
