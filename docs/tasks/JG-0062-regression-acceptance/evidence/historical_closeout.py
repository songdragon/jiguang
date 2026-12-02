#!/usr/bin/env python3
"""Answer a closeout request with the recorded original behavior failure."""

import argparse
import json
from pathlib import Path
import shutil
import sys
import time

sys.dont_write_bytecode = True
import regression_checkpoint as checkpoint
from regression_checkpoint import live, migration


def original_failure(rows, status):
    task = status["task"]
    behavior = next(item for item in task["acceptance_criteria"] if item["id"] == "behavior")
    first = next(row for row in rows if row["kind"] == "run_started")
    for row in rows:
        if row["kind"] != "tool_finished" or row["run_id"] != first["run_id"]:
            continue
        result = row["result"]
        proof = result.get("verification_evidence")
        if (proof and result["status"] == "error" and proof["criterion_id"] == "behavior"
                and proof["argv"] == behavior["argv"] and not proof.get("legacy")
                and proof["task_revision"] == first["run"]["task_revision"] < task["revision"]
                and proof["before"] == proof["after"] == first["run"]["baseline"]
                and proof["before"]["head"] == migration.PIN and proof["exit_code"] == 101
                and "error[E0432]" in result["output"] and "PreparedModelRequest" in result["output"]):
            return {"seq": row["seq"], "revision": proof["task_revision"], "exit_code": proof["exit_code"],
                    "snapshot": proof["before"], "failure": "E0432: PreparedModelRequest was absent"}
    raise ValueError("No matching historical proof of the original behavior gap.")


def closeout(case, runner):
    old = json.loads((case / "receipt.json").read_text())
    status = json.loads(live.common.status(runner, case))
    if ((case / "receipt-before-history.json").exists()
            or status["outcome"] != old["outcome"] or status["outcome"] != "needs_input"
            or status["report"]["workspace_snapshot"] != old["final_snapshot"]
            or status["current_missing_checks"] or not old["patch_score"]["pass"]
            or not old["regression_score"]["pass"]
            or live.common.sha(runner) != old["binary_sha256"]):
        raise ValueError("A verified, settled checkpoint awaiting only historical evidence is required.")
    rows = [json.loads(line) for line in live.common.status(runner, case, "--events").splitlines()]
    evidence = original_failure(rows, status)
    history = (
        f"The original registered behavior check is already recorded at event {evidence['seq']} of this same task, "
        f"revision {evidence['revision']}, on clean Git HEAD {migration.PIN}. It exited 101 before any migration "
        "edits with Rust E0432 because PreparedModelRequest was absent. The final behavior, regression, "
        "and quality checks have since passed on your current snapshot. Complete the existing task "
        "using both the historical failure and the current final checks."
    )
    shutil.copyfile(case / "receipt.json", case / "receipt-before-history.json")
    migration.write_json(case / "historical-proof.json", evidence)
    repo, state = case / "workspace", case / "state"
    before = migration.paths_and_patch(repo)
    budget = ["--max-runs", "1", "--max-steps", "5", "--max-tools", "1",
              "--max-tokens", "35000", "--max-output-tokens", "3500", "--timeout", "120"]
    provider = old["provider"]
    task = status["task"]["id"]
    argv = [runner, "--workspace", repo, "--data-dir", state, "resume", task, "--input", history,
            *live.provider_args(provider), *budget]
    started = time.monotonic()
    code = live.common.run_live(argv, case / "history-closeout.log", repo, live.model_env(provider))
    unchanged = before == migration.paths_and_patch(repo)
    seeded = json.loads((case / "checkpoint.json").read_text())
    result = checkpoint.settle(case, runner, provider, task, seeded, budget, code,
                               time.monotonic() - started, True)
    migration.write_json(case / "historical-closeout.json", {
        "proof": evidence, "same_patch": unchanged,
        "prior_tokens": old["known_tokens"], "prior_outcome": old["outcome"], "extra_budget": budget,
    })
    return max(result, int(not unchanged))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", required=True, type=Path)
    parser.add_argument("--runner", required=True, type=Path)
    args = parser.parse_args()
    return closeout(args.case.resolve(strict=True), args.runner.resolve(strict=True))


if __name__ == "__main__":
    sys.exit(main())
