#!/usr/bin/env python3
"""Resume the failing states or apply the independent mutation finding within the original budget."""

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
from replay import BASE, prepare_flash, review

BENCH = review.replay.checkpoint.prior.BENCH
sys.path.insert(0, str(BENCH))
from ledger_metrics import observe

FINDINGS = {
    "search": (
        "Independent fault injection: the current regression passed when the tool added one "
        "space on short lines, selected the last rather than first occurrence, or exceeded 512 "
        "bytes for a long literal. Repair only the registered regression. Exercise all three "
        "observable boundaries against the real CLI's recorded search result."
    ),
    "events": (
        "Independent fault injection: the current regression passed when run filtering "
        "worked only for the first Run of a Task. Its second launch starts a new Task. Repair "
        "only the registered regression. Resume the same Task into a distinct second Run "
        "and assert the second Run's filtered page against its expected durable events."
    ),
}


def prepare_gpt(case, task):
    archive = BASE / "candidate" / f"openai-{task}"
    review.replay.checkpoint.prior.bench.prepare(task, case)
    subprocess.run(["git", "apply", archive / "candidate.diff"], cwd=case / "workspace", check=True)
    old = Path((archive / "task.txt").read_text().splitlines()[0].split()[-1].removesuffix("."))
    tape = case / "seed.jsonl"
    tape.write_text((archive / "events.jsonl").read_text().replace(str(old.parent), str(case)))
    rows = list(map(json.loads, tape.read_text().splitlines()))
    review.replay.checkpoint.install_cli_checkpoint(case, tape)
    (case / "finding.txt").write_text(FINDINGS[task] + "\n")
    return rows[1]["run"]["budget"], rows[-1]["report"]


def trial(binary, root, provider, task):
    case = root / f"{provider}-{task}"
    budget, prior = prepare_flash(case, task) if provider == "deepseek" else prepare_gpt(case, task)
    initial_tools = budget["tools"] - prior["tools"]
    initial_steps = budget["steps"] - prior["steps"]
    initial_tokens = budget["tokens"] - prior["known_tokens"] - prior["estimated_tokens"]
    args = ["--workspace", str(case / "workspace"), "--data-dir", str(case / "state")]
    options = ["--max-steps", str(initial_steps), "--max-tools", str(initial_tools),
               "--max-tokens", str(initial_tokens), "--max-runs", "1",
               "--review-before-completion", "--format-on-closeout", "format"]
    initial = list(map(json.loads, (case / "seed.jsonl").read_text().splitlines()))
    previous = next(row["run"] for row in reversed(initial) if row["kind"] == "run_started")
    for command in initial[0]["task"]["allowed_commands"] + previous["granted_commands"]:
        options.extend(["--allow-command", json.dumps(command)])
    for argument, key in (("max-output-tokens", "output_tokens"),
                          ("max-input-bytes", "input_bytes"),
                          ("request-timeout", "request_seconds"),
                          ("timeout", "seconds")):
        options.extend(["--" + argument, str(budget[key])])
    if provider == "openai":
        options.extend(["--repair-regression", "regression", "--input", FINDINGS[task]])
    model_keys = {"OPENAI_API_KEY", "DEEPSEEK_API_KEY", "GLM_API_KEY", "ANTHROPIC_API_KEY"}
    own_key = f"{provider.upper()}_API_KEY"
    env = {key: value for key, value in os.environ.items() if key == own_key or key not in model_keys}
    with (case / "run.log").open("w") as log:
        run = subprocess.run([binary, "resume", *args, *options], cwd=case / "workspace",
                             env=env, stdout=log, stderr=subprocess.STDOUT, check=False)
    with (case / "events.jsonl").open("w") as stream:
        subprocess.run([binary, "status", *args, "--events"], stdout=stream, check=True)
    recorded = list(map(json.loads, (case / "events.jsonl").read_text().splitlines()))
    assert recorded[:len(initial)] == initial
    starts = [row["run"] for row in recorded[len(initial):] if row["kind"] == "run_started"]
    if not starts:
        return {"allowance": initial_tokens, "cli_exit": run.returncode,
                "start_error": (case / "run.log").read_text()[:1000]}
    resumed, = starts
    print(f"{case.name} reached a terminal outcome", flush=True)
    with (case / "judge.log").open("w") as log:
        graded = subprocess.run([sys.executable, "-I", BENCH / "grade.py", "judge", "--case", case],
                                stdout=log, stderr=subprocess.STDOUT, check=False)
    score = json.loads((case / "grade.json").read_text())
    assert graded.returncode == (0 if score["pass"] else 1)
    return {"allowance": initial_tokens, "cli_exit": run.returncode, "grade": score,
            "metrics": observe(case / "events.jsonl", resumed["id"])}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--out", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--source-commit", required=True)
    args = parser.parse_args()
    assert os.environ.get("OPENAI_API_KEY") and os.environ.get("DEEPSEEK_API_KEY")
    args.out.mkdir(mode=0o700)
    binary = args.out / "jiguang-frozen"
    shutil.copy2(args.binary, binary)
    manifest = {"source_commit": args.source_commit, "binary_sha256": sha256(binary.read_bytes()).hexdigest()}
    (args.out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    results = {}
    with ThreadPoolExecutor(max_workers=3) as pool:
        work = {pool.submit(trial, binary, args.out, provider, task): f"{provider}-{task}"
                for provider in ("deepseek", "openai") for task in ("search", "events")}
        for future in as_completed(work):
            results[work[future]] = future.result()
            (args.out / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
