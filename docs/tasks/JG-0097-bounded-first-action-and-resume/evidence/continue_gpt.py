#!/usr/bin/env python3
"""Resume one known compiler failure and score the resulting patch at the frozen baseline."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
BENCH = TASKS / "JG-0073-blind-self-development/evidence"
sys.path.insert(0, str(TASKS / "JG-0091-clean-tree-matrix/evidence"))
from run_matrix import check_desktop, dump, observe, trace_summary

sys.path.insert(0, str(BENCH))
from grade import migration

CAP = 16000


def continue_run(binary, case, out):
    check_desktop()
    receipt = json.loads((case / "receipt.json").read_bytes())
    original = json.loads((case / "status.json").read_bytes())
    assert receipt["subject"] == "search"
    assert receipt["ledger"]["profile"] == "openai-responses-v4"
    assert original["report"]["outcome"] == "budget_exhausted"
    assert original["run"]["id"] == receipt["ledger"]["run"]
    assert original["run"]["model"]["model"] == "gpt-6.2-sol"
    assert original["run"]["model"]["endpoint"] == "https://api.openai.com/v1/responses"
    assert os.environ.get("OPENAI_API_KEY")
    workspace = case / "workspace"
    _, patch = migration.paths_and_patch(workspace)
    assert patch.encode() == (case / "candidate.diff").read_bytes()
    policy = json.loads((case.parent / "manifest.json").read_bytes())
    formatter = next(entry["formatter"] for entry in policy["cases"] if entry["case"] == case.name)

    out.mkdir(mode=0o700)
    shutil.copytree(workspace, out / "workspace-before", symlinks=True)
    shutil.copytree(case / "state", out / "state")
    prefix = [binary, "--workspace", workspace, "--data-dir", out / "state"]
    env = {key: value for key, value in os.environ.items()
           if not key.endswith("_API_KEY") or key == "OPENAI_API_KEY"}
    before = json.loads(subprocess.check_output([*prefix, "status", "--json"], cwd=workspace, env=env))
    assert before["run"]["id"] == original["run"]["id"]
    assert before["current_missing_criteria"] == original["current_missing_criteria"]
    settings = ["--profile", "openai-responses-v5", "--max-tokens", str(CAP),
                "--max-input-bytes", "32000", "--max-output-tokens", "6000", "--max-tools", "18",
                "--max-steps", "10", "--max-runs", "1", "--timeout", "300", "--request-timeout", "70",
                "--format-on-closeout", original["run"]["format_on_closeout"],
                "--allow-command", json.dumps(formatter)]
    manifest = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(), "start_run": original["run"]["id"],
                "prior_patch_sha256": sha256(patch.encode()).hexdigest(), "continuation_token_cap": CAP,
                "prior_run_tokens": original["report"]["known_tokens"], "settings": settings}
    dump(out / "manifest.json", manifest)
    with (out / "run.log").open("x") as log:
        resumed = subprocess.run([*prefix, "resume", *settings], cwd=workspace, env=env,
                                 stdout=log, stderr=subprocess.STDOUT, timeout=335)
    for name, flags in (("status.json", ["--json"]), ("events.jsonl", ["--events"])):
        with (out / name).open("x") as output:
            subprocess.run([*prefix, "status", *flags], cwd=workspace, env=env, stdout=output,
                           check=True, timeout=30)
    finish(case, out, resumed.returncode)


def finish(case, out, cli_exit=None):
    original = json.loads((case / "status.json").read_bytes())
    manifest = json.loads((out / "manifest.json").read_bytes())
    after = json.loads((out / "status.json").read_bytes())
    assert after["run"]["resumed_from"] == original["run"]["id"]
    assert manifest["start_run"] == original["run"]["id"]
    assert after["task"] == original["task"]
    run_id = after["run"]["id"]
    events = out / "events.jsonl"
    rows = [json.loads(row) for row in events.read_text().splitlines()]
    ledger = observe(events, run_id)
    requests, checks = trace_summary([row for row in rows if row.get("run_id") == run_id])
    judge = out / "judge"
    judge.mkdir()
    shutil.copytree(case / "workspace", judge / "workspace", symlinks=True)
    shutil.copyfile(case / "case.json", judge / "case.json")
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    with (out / "judge.log").open("x") as log:
        judged = subprocess.run([sys.executable, BENCH / "grade.py", "judge", "--case", judge],
                                env=env, stdout=log, stderr=subprocess.STDOUT, timeout=840)
    assert judged.returncode in (0, 1)
    report = {"cli_exit": cli_exit, "ledger": ledger, "requests": requests,
              "checks": checks, "grade": json.loads((judge / "grade.json").read_bytes()),
              "total_known_tokens": manifest["prior_run_tokens"] + after["report"]["known_tokens"]}
    dump(out / "receipt.json", report)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--case", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--settled", action="store_true",
                        help="Score a saved continuation without another model call.")
    args = parser.parse_args()
    if args.settled:
        finish(args.case.resolve(), args.out.resolve())
    elif args.binary:
        continue_run(args.binary.resolve(), args.case.resolve(), args.out.resolve())
    else:
        parser.error("A live continuation requires --binary")
