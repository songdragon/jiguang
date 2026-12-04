#!/usr/bin/env python3
"""Resume two observed JG-0198 checkpoints at their earned balances."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
ARCHIVE = TASKS / "JG-0198-frozen-three-model-matrix/evidence/candidate"
spec = spec_from_file_location(
    "review", TASKS / "JG-0192-retain-evidence-through-budget-transitions/evidence/replay_review.py",
)
review = module_from_spec(spec)
spec.loader.exec_module(review)
CHECKPOINTS = {
    "openai-search": ("search", 95, "OPENAI_API_KEY"),
    "deepseek-events": ("events", 30, "DEEPSEEK_API_KEY"),
}


def seed(name, case, runtime):
    task, seq, _ = CHECKPOINTS[name]
    original = runtime / name
    archive = ARCHIVE / name
    setup = review.replay.checkpoint
    setup.prior.bench.prepare(task, case)
    patch = archive / "candidate.diff"
    if name == "openai-search":
        subprocess.run(["git", "apply", patch], cwd=case / "workspace", check=True)
    else:
        assert not patch.stat().st_size, "The earlier checkpoint precedes the first edit."
    text = (archive / "events.jsonl").read_text().replace(str(original), str(case))
    rows = [json.loads(line) for line in text.splitlines()]
    initial = review.settle_at(rows, seq)
    tape = case / "seed.jsonl"
    tape.write_text("".join(json.dumps(row) + "\n" for row in initial))
    setup.install_cli_checkpoint(case, tape)
    identifier = initial[0]["task_id"]
    source, = original.glob(f"state/*/{identifier}")
    dest = next((case / "state").iterdir()) / identifier
    for directory in ("artifacts", "private-model-replay"):
        if (source / directory).is_dir():
            shutil.copytree(source / directory, dest / directory)
    return initial


def run(binary, name, case, runtime, steps):
    initial = seed(name, case, runtime)
    run = initial[1]["run"]
    budget = run["budget"]
    used = initial[-1]["report"]
    remaining = {
        "max-tokens": budget["tokens"] - used["known_tokens"],
        "max-tools": budget["tools"] - used["tools"],
        "max-steps": budget["steps"] - used["steps"],
        "max-input-bytes": budget["input_bytes"],
        "max-output-tokens": budget["output_tokens"],
        "request-timeout": budget["request_seconds"],
        "timeout": budget["seconds"],
    }
    if steps is not None:
        remaining["max-steps"] = min(remaining["max-steps"], steps)
    options = ["--max-runs", "1", "--review-before-completion",
               "--format-on-closeout", run["format_on_closeout"]]
    for flag, value in remaining.items():
        options.extend(["--" + flag, str(value)])
    for command in initial[0]["task"]["allowed_commands"] + run["granted_commands"]:
        options.extend(["--allow-command", json.dumps(command)])
    workspace = case / "workspace"
    location = ["--workspace", workspace, "--data-dir", case / "state"]
    _, checkpoint, key = CHECKPOINTS[name]
    other_model_keys = {"OPENAI_API_KEY", "DEEPSEEK_API_KEY", "GLM_API_KEY"} - {key}
    env = {key: value for key, value in os.environ.items() if key not in other_model_keys}
    with (case / "run.log").open("w") as log:
        result = subprocess.run([binary, "resume", *location, *options], cwd=workspace,
                                env=env, stdout=log, stderr=subprocess.STDOUT, check=False)
    raw = subprocess.check_output([binary, "status", *location, "--events"], text=True, env=env)
    full = [json.loads(line) for line in raw.splitlines()]
    assert full[:len(initial)] == initial
    events = full[len(initial):]
    (case / "events.jsonl").write_text("".join(json.dumps(row) + "\n" for row in events))
    assert events and events[-1]["kind"] == "run_settled", f"Resume failed: {case / 'run.log'}"
    bench = review.replay.checkpoint.prior.BENCH
    with (case / "judge.log").open("w") as log:
        subprocess.run([sys.executable, "-I", bench / "grade.py", "judge", "--case", case],
                       stdout=log, stderr=subprocess.STDOUT, check=False)
    grade = json.loads((case / "grade.json").read_text())
    patch = case / "candidate.diff"
    assert sha256(patch.read_bytes()).hexdigest() == grade["patch_sha256"]
    outcome = {
        "after_seq": checkpoint, "remaining_budget": remaining, "exit_code": result.returncode,
        "report": events[-1]["report"], "grade": grade,
    }
    print(f"{name}: {outcome['report']['outcome']}", flush=True)
    return outcome


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "out", "runtime"):
        parser.add_argument("--" + name, type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--case", action="append", choices=CHECKPOINTS)
    parser.add_argument("--steps", type=int)
    args = parser.parse_args()
    if args.steps is not None and args.steps < 1:
        parser.error("--steps must be positive")
    names = list(dict.fromkeys(args.case or CHECKPOINTS))
    for _, _, key in (CHECKPOINTS[name] for name in names):
        if not os.environ.get(key):
            parser.error(f"Missing {key}")
    args.out.mkdir(mode=0o700)
    binary = shutil.copy2(args.binary, args.out / "jiguang-frozen")
    manifest = {"source_commit": args.source_commit, "binary_sha256": sha256(binary.read_bytes()).hexdigest()}
    (args.out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    with ThreadPoolExecutor(max_workers=2) as pool:
        jobs = {name: pool.submit(run, binary, name, args.out / name, args.runtime, args.steps)
                for name in names}
        outcomes = {name: job.result() for name, job in jobs.items()}
    (args.out / "results.json").write_text(json.dumps(outcomes, indent=2) + "\n")


if __name__ == "__main__":
    main()
