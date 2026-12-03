#!/usr/bin/env python3
"""Continue a scored search workspace with copied state and the same registered checks."""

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
sys.path.insert(0, str(BENCH))
from grade import migration


def write(path, record):
    path.write_text(json.dumps(record, ensure_ascii=False, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "case", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--checkpoint", type=lambda value: Path(value).resolve())
    parser.add_argument("--max-tokens", type=int, required=True)
    args = parser.parse_args()
    case, out = args.case, args.out
    checkpoint = args.checkpoint or case
    workspace = case / "workspace"
    prior = json.loads((checkpoint / "status.json").read_text())
    matrix = json.loads((case.parent / "manifest.json").read_text())
    settings = next(subject for subject in matrix["cases"] if subject["case"] == case.name)
    assert settings["task"] == "search"
    key_name = {"openai": "OPENAI_API_KEY", "deepseek": "DEEPSEEK_API_KEY"}[settings["provider"]]
    _, patch = migration.paths_and_patch(workspace)
    patch_file = checkpoint / ("judge/candidate.diff" if args.checkpoint else "candidate.diff")
    prior_binary = json.loads((checkpoint / "manifest.json").read_text()) if args.checkpoint else matrix
    assert patch.encode() == patch_file.read_bytes()
    out.mkdir(mode=0o700)
    shutil.copytree(checkpoint / "state", out / "state")
    env = {key: value for key, value in os.environ.items()
           if not key.endswith("_API_KEY") or key == key_name}
    assert env.get(key_name)
    prefix = [args.binary, "--workspace", workspace, "--data-dir", out / "state"]
    status = json.loads(subprocess.check_output([*prefix, "status", "--json"], env=env, timeout=15))
    assert status["run"]["id"] == prior["run"]["id"] and status["report"] == prior["report"]
    budget = matrix["budget"] | {"max-tokens": args.max_tokens}
    flags = [item for key, value in budget.items() for item in (f"--{key}", str(value))]
    command = [*prefix, "resume", *settings["model_args"], *flags,
               "--allow-command", json.dumps(settings["formatter"]), "--format-on-closeout", "format"]
    if matrix["review_before_completion"]:
        command.append("--review-before-completion")
    write(out / "manifest.json", {
        "binary_sha256": sha256(args.binary.read_bytes()).hexdigest(),
        "prior_binary_sha256": prior_binary["binary_sha256"],
        "prior_run": prior["run"]["id"],
        "prior_patch_sha256": sha256(patch.encode()).hexdigest(),
        "prior_known_tokens": prior["report"]["known_tokens"],
        "prompt_sha256": settings["prompt_sha256"],
        "budget": budget,
        "formatter": settings["formatter"],
    })
    with (out / "run.log").open("x") as log:
        result = subprocess.run(command, cwd=workspace, env=env, stdout=log,
                                stderr=subprocess.STDOUT, timeout=budget["timeout"] + 35)
    rows = subprocess.check_output([*prefix, "status", "--events"], env=env, timeout=30)
    (out / "events.jsonl").write_bytes(rows)
    status = json.loads(subprocess.check_output([*prefix, "status", "--json"], env=env, timeout=30))
    write(out / "status.json", status)
    judge = out / "judge"
    judge.mkdir()
    shutil.copyfile(case / "case.json", judge / "case.json")
    (judge / "workspace").symlink_to(workspace, target_is_directory=True)
    (judge / "target").symlink_to(case / "target", target_is_directory=True)
    with (judge / "judge.log").open("x") as log:
        checked = subprocess.run([sys.executable, "-I", BENCH / "grade.py", "judge", "--case", judge],
                                 env=env, stdout=log, stderr=subprocess.STDOUT, timeout=840)
    assert checked.returncode in (0, 1)
    grade = json.loads((judge / "grade.json").read_text())
    write(out / "receipt.json", {
        "outcome": status["report"]["outcome"],
        "cli_exit": result.returncode,
        "known_tokens": status["report"]["known_tokens"],
        "estimated_tokens": status["report"]["estimated_tokens"],
        "prior_known_tokens": prior["report"]["known_tokens"],
        "independent_grade": grade,
    })


if __name__ == "__main__":
    main()
