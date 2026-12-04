#!/usr/bin/env python3
"""Resume the archived search and paging repairs at their earned remaining budgets."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import os
from pathlib import Path
from shutil import copy2
import subprocess
import sys

sys.dont_write_bytecode = True
from replay import PRIOR, probe, seed

PROVIDERS = {"openai", "deepseek", "glm", "anthropic"}


def trial(binary, case, provider, task, archives, original_state, private_replay, expected_tokens):
    initial = seed(case, task, archives, original_state, private_replay)
    previous = next(row["run"] for row in reversed(initial) if row["kind"] == "run_started")
    formatter = next(row["run"] for row in reversed(initial)
                     if row["kind"] == "run_started" and row["run"].get("format_on_closeout"))
    last_report = initial[-1]["report"]
    budget = previous["budget"]
    remaining = {
        "max-tokens": budget["tokens"] - last_report["known_tokens"] - last_report["estimated_tokens"],
        "max-tools": budget["tools"] - last_report["tools"],
        "max-input-bytes": budget["input_bytes"], "max-output-tokens": budget["output_tokens"],
        "request-timeout": budget["request_seconds"], "timeout": budget["seconds"],
        "max-steps": 2,
    }
    assert remaining["max-tokens"] == expected_tokens
    prefix = ["--workspace", str(case / "workspace"), "--data-dir", str(case / "state")]
    options = ["--max-runs", "1", "--review-before-completion",
               "--format-on-closeout", formatter["format_on_closeout"]]
    for key, value in remaining.items():
        options.extend(["--" + key, str(value)])
    commands = initial[0]["task"]["allowed_commands"] + formatter["granted_commands"]
    for command in commands:
        options.extend(["--allow-command", json.dumps(command)])
    other_keys = {name.upper() + "_API_KEY" for name in PROVIDERS - {provider}}
    env = {key: value for key, value in os.environ.items() if key not in other_keys}
    with (case / "run.log").open("w") as log:
        completed = subprocess.run([binary, "resume", *prefix, *options], env=env,
                                   cwd=case / "workspace", stdout=log, stderr=subprocess.STDOUT,
                                   check=False)
    raw = subprocess.check_output([binary, "status", *prefix, "--events"], text=True, env=env)
    full = list(map(json.loads, raw.splitlines()))
    assert full[:len(initial)] == initial
    events = full[len(initial):]
    (case / "events.jsonl").write_text("".join(json.dumps(row) + "\n" for row in events))
    bench = probe.prior.review.replay.checkpoint.prior.BENCH
    with (case / "judge.log").open("w") as log:
        subprocess.run([sys.executable, "-I", bench / "grade.py", "judge", "--case", case],
                       stdout=log, stderr=subprocess.STDOUT, check=False)
    usage = [row["usage"] for row in events if row["kind"] == "model_finished" and row.get("usage")]
    result = {
        "budget": remaining, "exit_code": completed.returncode,
        "receipts": usage, "known_tokens": sum(sum(row.values()) for row in usage),
        "run_report": next((row["report"] for row in reversed(events) if row["kind"] == "run_settled"), None),
        "independent_grade": json.loads((case / "grade.json").read_text()),
    }
    (case / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("binary", "out", "gpt-case", "gpt-tape", "flash-case"):
        parser.add_argument("--" + flag, type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--flash-private", type=lambda value: Path(value).resolve(),
                        required=True, action="append")
    parser.add_argument("--case", choices=("gpt-events", "flash-search"), action="append")
    args = parser.parse_args()
    cases = set(args.case or ["gpt-events", "flash-search"])
    keys = {"gpt-events": "OPENAI_API_KEY", "flash-search": "DEEPSEEK_API_KEY"}
    for key in (keys[case] for case in cases):
        if not os.environ.get(key):
            parser.error(f"{key} is required")
    args.out.mkdir(mode=0o700)
    binary = args.out / "jiguang-frozen"
    copy2(args.binary, binary)
    manifest = {"source_commit": args.source_commit,
                "binary_sha256": sha256(binary.read_bytes()).hexdigest()}
    (args.out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    gpt = {"root": args.gpt_case, "tapes": [args.gpt_tape],
           "patch": PRIOR / "observed-fixture/openai-events/candidate.diff"}
    flash = {"root": args.flash_case, "tapes": [args.flash_case / "seed.jsonl", args.flash_case / "events.jsonl"],
             "patch": PRIOR / "exact-invocation/deepseek-search/candidate.diff"}
    with ThreadPoolExecutor(max_workers=2) as pool:
        trials = {
            "gpt-events": ("openai", "events", gpt, args.gpt_case, (), 4074),
            "flash-search": ("deepseek", "search", flash, args.flash_case, args.flash_private, 5312),
        }
        futures = {name: pool.submit(trial, binary, args.out / name, *details)
                   for name, details in trials.items() if name in cases}
        results = {name: future.result() for name, future in futures.items()}
    (args.out / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
