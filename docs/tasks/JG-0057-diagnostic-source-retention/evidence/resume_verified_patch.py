"""Measure an explicit same-Task resume after a patch independently passed."""

import argparse
import json
import os
from pathlib import Path
import shutil
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] /
                       "JG-0040-long-self-development-evaluation" / "evidence"))
import benchmark as bench


def run_registered_checks(trial, command, task_id, missing):
    runner = command[0]
    workspace, data_dir = trial / "workspace", trial / "state"
    script = trial / "automatic-verification.json"
    bench.write_json(script, [
        {"action": "tool", "call": {"tool": "verify", "criterion_id": check["criterion_id"]}}
        for check in missing
    ] + [{"action": "needs_input", "message": "The registered checks have settled."}])
    env = bench.local_env()
    env["HOME"] = os.environ["HOME"]
    args = [runner, "--workspace", workspace, "--data-dir", data_dir, "resume", task_id,
            "--provider", "fake", "--profile", "baseline", "--fake-script", script,
            "--max-runs", "1", "--max-steps", "8", "--max-tools", "8"]
    code = bench.run_live(args, trial / "automatic-verification.log", workspace, env)
    status = json.loads(bench.status(Path(runner), trial))
    checks = status["report"]["verified_checks"]
    snapshot = status["report"]["workspace_snapshot"]
    assert code == 1 and status["outcome"] == "needs_input"
    assert not status["current_missing_checks"]
    assert all(check["evidence"]["before"] == check["evidence"]["after"] == snapshot for check in checks)
    return {"snapshot": snapshot, "verified_criteria": [check["criterion_id"] for check in checks]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trial", type=Path)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("--verify-before-resume", action="store_true")
    args = parser.parse_args()
    trial = args.trial.resolve(strict=True)
    suffix = "verified-resume" if args.verify_before_resume else "resume"
    before_dir = trial / f"before-{suffix}"
    before_dir.mkdir(mode=0o700)
    for name in ("runner.json", "manifest.json", "receipt.json", "grade.json",
                 "events.jsonl", "changes.diff", "final-status.json"):
        shutil.copy2(trial / name, before_dir / name)

    before = json.loads((before_dir / "receipt.json").read_text())
    assert before["outcome"] == "budget_exhausted" and before["grade"]["pass"]
    assert before["missing"] and all(check["reason"] == "workspace_changed" for check in before["missing"])
    runner = json.loads((before_dir / "runner.json").read_text())
    command = list(runner["options"])
    if "--input" in command:
        index = command.index("--input")
        del command[index:index + 2]
    automation = None
    if args.verify_before_resume:
        automation = run_registered_checks(trial, command, runner["task_id"], before["missing"])
        command[command.index("--max-tokens") + 1] = "35000"
        command.extend(["--input", "The registered acceptance checks have passed on the current workspace. Review their evidence and give the final report. If you find a specific unmet requirement, only then make the necessary change and verify again."])
    env = bench.local_env()
    env["HOME"] = os.environ["HOME"]
    credential = bench.KEYS[runner["provider"]]
    env[credential] = os.environ[credential]

    started = time.monotonic()
    exit_code = bench.run_live(command, trial / f"{suffix}.log", trial / "workspace", env)
    current = bench.collect_trace(trial, Path(command[0]), exit_code, runner["task_id"], None)
    current["seconds"] = round(time.monotonic() - started, 3)
    status = json.loads((trial / "final-status.json").read_text())
    assert runner["task_id"] == status["task"]["id"]
    exit_code = bench.score_trial(trial, args.baseline.resolve(strict=True), current, False)
    bench.write_json(trial / f"{suffix}-delta.json", {
        "task_id": runner["task_id"], "automatic_verification": automation,
        "before": {field: before[field] for field in ("outcome", "known_tokens", "verified_criteria")},
        "after": {field: current[field] for field in ("outcome", "known_tokens", "verified_criteria", "delivered")},
        "added_tokens": current["known_tokens"] - before["known_tokens"],
        "added_model_requests": current["model_requests"] - before["model_requests"],
        "same_patch": before["grade"]["patch_sha256"] == current["grade"]["patch_sha256"],
        "independent_pass": current["grade"]["pass"],
        "patch_sha256": current["grade"]["patch_sha256"],
    })
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
