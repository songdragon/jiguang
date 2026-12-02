#!/usr/bin/env python3
"""Measure one additional diagnostic-guided continuation of a real migration."""

import argparse
import json
from pathlib import Path
import shutil
import sys
import time

sys.dont_write_bytecode = True
import migration_live as live
from diagnostic_checkpoint import automatic_windows, current_failure, read_windows, recover_diagnostic

sys.path.insert(0, str(live.migration.TASKS / "JG-0058-verified-closeout-reserve" / "evidence"))
from closeout_reserve import probe_checks, with_options


INPUT = (
    "Finish the original migration, including its regression coverage. Use the current registered "
    "diagnostic and source evidence to make the smallest remaining corrections. Run both registered "
    "checks on the final workspace before completing."
)


def resume(case, runner):
    repo = case / "workspace"
    old = json.loads((case / "receipt.json").read_text())
    original = json.loads((case / "runner.json").read_text())
    status = json.loads(live.common.status(runner, case))
    if ((case / "receipt-before-guidance.json").exists() or old["delivered"]
            or status["outcome"] not in ("blocked", "budget_exhausted")
            or any(status[key] is not None for key in ("pending_approval", "pending_operation", "pending_batch"))
            or status["report"]["workspace_snapshot"] != old["current_snapshot"]
            or original["binary_sha256"] != live.common.sha(runner)):
        raise ValueError("An unused, settled checkpoint on the same binary and snapshot is required.")
    for name in ("receipt.json", "changes.diff", "final-status.json"):
        source = case / name
        shutil.copyfile(source, source.with_stem(source.stem + "-before-guidance"))
    status, probe = probe_checks(case, runner, status, live.migration.CRITERIA)
    if not probe["stable"]:
        raise RuntimeError("Registered checks did not preserve the checkpoint snapshot.")
    rows = [json.loads(line) for line in live.common.status(runner, case, "--events").splitlines()]
    failure = current_failure(status, rows, "quality")
    artifact, anchors, receipts = None, [], []
    if failure is not None:
        _, observation = failure
        status, output, artifact = recover_diagnostic(case, runner, status, observation)
        windows, anchors = automatic_windows(repo, output)
        status, receipts = read_windows(case, runner, status, windows)
    provider = original["provider"]
    reads = len(receipts) + int(artifact is not None) + len(probe["executed"])
    budget = with_options(live.BUDGET, max_runs=1, max_steps=18, max_tools=28 - reads,
                          max_tokens=85_000, timeout=240)
    argv = [runner, "--workspace", repo, "--data-dir", case / "state", "resume", status["task"]["id"],
            *live.provider_args(provider), *budget, "--input", INPUT]
    guidance = {"registered_preflight": probe, "artifact": artifact, "anchors": anchors,
                "source_receipts": receipts, "additional_budget": budget, "prior_outcome": old["outcome"],
                "prior_known_tokens": old["known_tokens"], "prior_independent_score": old["grade"]}
    live.common.write_json(case / "guidance.json", guidance)
    started = time.monotonic()
    code = live.common.run_live(argv, case / "diagnostic-resume.log", repo, live.model_env(provider))
    return live.settle(case, runner, code, time.monotonic() - started, diagnostic_guidance=guidance)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", required=True, type=Path)
    parser.add_argument("--runner", required=True, type=Path)
    args = parser.parse_args()
    return resume(args.case.resolve(strict=True), args.runner.resolve(strict=True))


if __name__ == "__main__":
    sys.exit(main())
