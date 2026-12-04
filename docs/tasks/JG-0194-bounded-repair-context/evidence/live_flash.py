#!/usr/bin/env python3
"""One official Flash reply at the original 4,236-token repair checkpoint."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
from replay import checkpoint, install, prior


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("binary", "out", "private-replay"):
        parser.add_argument("--" + flag, type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    if not os.environ.get("DEEPSEEK_API_KEY"):
        parser.error("DEEPSEEK_API_KEY is required")
    args.out.mkdir(mode=0o700)
    case = args.out / "case"
    rows = checkpoint(case, "deepseek", "search")
    install(case, rows)
    task = rows[0]["task"]
    previous = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
    report = rows[-1]["report"]
    budget = previous["budget"]
    tokens = budget["tokens"] - report["known_tokens"] - report["estimated_tokens"]
    assert tokens == 4236 and previous["model"]["vendor"] == "deepseek"
    assert args.private_replay.is_dir()
    task_state = next((case / "state").iterdir()) / task["id"]
    shutil.copytree(args.private_replay, task_state / "private-model-replay")
    flags = ["--workspace", str(case / "workspace"), "--data-dir", str(case / "state")]
    options = ["--max-steps", "1", "--max-runs", "1", "--max-tokens", str(tokens),
               "--max-tools", str(budget["tools"] - report["tools"]),
               "--format-on-closeout", previous["format_on_closeout"], "--review-before-completion"]
    for command in task["allowed_commands"] + previous["granted_commands"]:
        options.extend(["--allow-command", json.dumps(command)])
    for flag, field in (("max-output-tokens", "output_tokens"), ("max-input-bytes", "input_bytes"),
                        ("request-timeout", "request_seconds"), ("timeout", "seconds")):
        options.extend(["--" + flag, str(budget[field])])
    env = {key: value for key, value in os.environ.items()
           if key not in {"OPENAI_API_KEY", "ANTHROPIC_API_KEY", "GLM_API_KEY"}}
    with (args.out / "run.log").open("w") as log:
        execution = subprocess.run([args.binary, "resume", *flags, *options], cwd=case / "workspace",
                                   env=env, stdout=log, stderr=subprocess.STDOUT, check=False)
    raw = subprocess.check_output([args.binary, "status", *flags, "--events"], text=True, env=env)
    events = list(map(json.loads, raw.splitlines()))
    assert events[:len(rows)] == rows
    new = events[len(rows):]
    (args.out / "events.jsonl").write_text("".join(json.dumps(row) + "\n" for row in new))
    _, patch = prior.review.replay.checkpoint.prior.bench.migration.paths_and_patch(
        case / "workspace")
    (args.out / "candidate.diff").write_text(patch)
    result = {"binary_sha256": sha256(args.binary.read_bytes()).hexdigest(),
              "allowance": tokens, "cli_exit": execution.returncode,
              "request_reservations": [row["token_reservation"] for row in new
                                       if row["kind"] == "model_started"],
              "receipts": [row.get("usage") for row in new if row["kind"] == "model_finished"],
              "final_report": next((row["report"] for row in reversed(new)
                                    if row["kind"] == "run_settled"), None)}
    (args.out / "result.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
