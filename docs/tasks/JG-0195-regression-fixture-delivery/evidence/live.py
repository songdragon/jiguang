#!/usr/bin/env python3
"""Run the two pre-regression checkpoints with their original remaining budgets."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
from replay import probe, seed

CASES = {"deepseek-search": ("deepseek", "search", 51), "openai-events": ("openai", "events", 54)}
KEYS = {"OPENAI_API_KEY", "DEEPSEEK_API_KEY", "GLM_API_KEY", "ANTHROPIC_API_KEY"}


def trial(binary, case, name, private_replay):
    provider, task_name, endpoint = CASES[name]
    task, prior, report = seed(case, provider, task_name, endpoint, private_replay)
    budget = prior["budget"]
    remaining = {
        "max-tokens": budget["tokens"] - report["known_tokens"] - report["estimated_tokens"],
        "max-steps": budget["steps"] - report["steps"],
        "max-tools": budget["tools"] - report["tools"],
        "max-output-tokens": budget["output_tokens"],
        "max-input-bytes": budget["input_bytes"],
        "request-timeout": budget["request_seconds"],
        "timeout": budget["seconds"],
    }
    assert remaining["max-tokens"] == {"deepseek-search": 9878, "openai-events": 15200}[name]
    prefix = ["--workspace", str(case / "workspace"), "--data-dir", str(case / "state")]
    options = ["--max-runs", "1", "--review-before-completion", "--format-on-closeout", prior["format_on_closeout"]]
    for flag, value in remaining.items():
        options.extend(["--" + flag, str(value)])
    for command in task["allowed_commands"] + prior["granted_commands"]:
        options.extend(["--allow-command", json.dumps(command)])
    key = f"{provider.upper()}_API_KEY"
    env = {name: value for name, value in os.environ.items() if name == key or name not in KEYS}
    with (case / "run.log").open("w") as log:
        process = subprocess.run([binary, "resume", *prefix, *options], cwd=case / "workspace",
                                 stdout=log, stderr=subprocess.STDOUT, env=env, check=False)
    raw = subprocess.check_output([binary, "status", *prefix, "--events"], text=True, env=env)
    all_events = list(map(json.loads, raw.splitlines()))
    checkpoint = list(map(json.loads, (case / "seed.jsonl").read_text().splitlines()))
    assert all_events[:len(checkpoint)] == checkpoint
    events = all_events[len(checkpoint):]
    (case / "events.jsonl").write_text("".join(json.dumps(row) + "\n" for row in events))
    verifier = probe.prior.review.replay.checkpoint.prior.BENCH
    with (case / "judge.log").open("w") as log:
        subprocess.run([sys.executable, "-I", verifier / "grade.py", "judge", "--case", case],
                       stdout=log, stderr=subprocess.STDOUT, check=False)
    known = [event["usage"] for event in events if event["kind"] == "model_finished" and event.get("usage")]
    result = {
        "budget": remaining, "cli_exit": process.returncode,
        "requests": sum(row["kind"] == "model_started" for row in events),
        "receipts": known, "known_tokens": sum(sum(usage.values()) for usage in known),
        "run_report": next((row["report"] for row in reversed(events) if row["kind"] == "run_settled"), None),
        "independent_grade": json.loads((case / "grade.json").read_text()),
    }
    (case / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "out"):
        parser.add_argument("--" + name, type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--private-replay", type=lambda value: Path(value).resolve(),
                        action="append", default=[])
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--case", choices=CASES, action="append")
    args = parser.parse_args()
    names = args.case or list(CASES)
    assert len(set(names)) == len(names)
    if "deepseek-search" in names and not args.private_replay:
        parser.error("Flash checkpoint replay requires the original private replay stores")
    for case in names:
        key = f"{CASES[case][0].upper()}_API_KEY"
        if not os.environ.get(key):
            parser.error(f"{key} is required")
    args.out.mkdir(mode=0o700)
    frozen = args.out / "jiguang-frozen"
    shutil.copy2(args.binary, frozen)
    manifest = dict(source_commit=args.source_commit, binary_sha256=sha256(frozen.read_bytes()).hexdigest())
    (args.out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    with ThreadPoolExecutor(max_workers=2) as pool:
        jobs = {name: pool.submit(trial, frozen, args.out / name, name,
                                  args.private_replay if CASES[name][0] == "deepseek" else None)
                for name in names}
        results = {name: job.result() for name, job in jobs.items()}
    (args.out / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
