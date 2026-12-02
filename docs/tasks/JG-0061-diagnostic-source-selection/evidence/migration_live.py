#!/usr/bin/env python3
"""Run an official model on the clean adapter migration with independent scoring."""

import argparse
from contextlib import redirect_stderr, redirect_stdout
import json
import os
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
import migration
import benchmark as common


BUDGET = [
    "--max-runs", "2", "--max-steps", "32", "--max-tools", "42", "--max-tokens", "160000",
    "--max-output-tokens", "5500", "--max-input-bytes", "105000", "--request-timeout", "80",
    "--timeout", "370",
]


def provider_args(provider):
    model, profile, *protocol = common.SETTINGS[provider]
    return ["--provider", provider, "--model", model, "--profile", profile, *protocol]


def model_env(provider):
    env = common.local_env()
    key = common.KEYS[provider]
    env["HOME"], env[key] = os.environ["HOME"], os.environ[key]
    return env


def settle(case, runner, code, elapsed, **metadata):
    status = json.loads(common.status(runner, case))
    trace = common.collect_trace(case, runner, code, status["task"]["id"], None)
    with (case / "judge.log").open("w") as log, redirect_stdout(log), redirect_stderr(log):
        migration.judge(case)
    grade = json.loads((case / "grade.json").read_text())
    trace.update(seconds=round(elapsed, 3), grade=grade, delivered=(
        grade["pass"] and code == 0 and trace["outcome"] == "completed"
        and trace["reproduced_feature_gap"] and not trace["final_only_checks_before_write"]
        and set(trace["verified_criteria"]) == set(migration.CRITERIA)
    ), **metadata)
    common.write_json(case / "receipt.json", trace)
    print(json.dumps({key: trace[key] for key in ("outcome", "known_tokens", "model_requests",
                                                 "verified_criteria", "delivered")}, indent=2))
    return int(not trace["delivered"])


def live(case, runner, provider):
    if not case.exists():
        migration.prepare(case)
    repo, state = case / "workspace", case / "state"
    if (case / "runner.json").exists() or migration.git(repo, "status", "--porcelain").strip():
        raise ValueError("A clean, unused migration case is required.")
    if migration.git(repo, "rev-parse", "HEAD").strip() != migration.PIN:
        raise ValueError("The case must use the pinned migration commit.")
    goal = migration.GOAL.read_text()
    model, profile, *_ = common.SETTINGS[provider]
    argv = [runner, "--workspace", repo, "--data-dir", state, "run", goal, *provider_args(provider), *BUDGET]
    for criterion in migration.registered(case):
        argv.extend(["--accept", json.dumps(criterion)])
    common.write_json(case / "runner.json", {
        "model": model, "provider": provider, "profile": profile,
        "binary_sha256": common.sha(runner), "budget": BUDGET,
        "workspace_commit": migration.PIN, "workspace_tree": migration.TREE,
        "goal_sha256": common.sha(migration.GOAL),
    })
    started = time.monotonic()
    code = common.run_live(argv, case / "run.log", repo, model_env(provider))
    return settle(case, runner, code, time.monotonic() - started)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--runner", required=True, type=Path)
    parser.add_argument("--provider", required=True, choices=common.SETTINGS)
    args = parser.parse_args()
    return live(args.out.resolve(), args.runner.resolve(strict=True), args.provider)


if __name__ == "__main__":
    sys.exit(main())
