#!/usr/bin/env python3
"""Repeat the three archived search trials with one supplied candidate binary."""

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
TASKS = Path(__file__).resolve().parents[2]
BENCH = TASKS / "JG-0073-blind-self-development/evidence"
PREVIOUS = TASKS / "JG-0177-scoped-regression-and-search-matrix/evidence/cold-search"
sys.path.insert(0, str(BENCH))
from grade import prepare
from ledger_metrics import observe

KEY_NAMES = {"openai": "OPENAI_API_KEY", "deepseek": "DEEPSEEK_API_KEY", "glm": "GLM_API_KEY"}


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def write(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def configure(out, entry, budget):
    case = out / entry["case"]
    prepare("search", case)
    assert json.loads((case / "case.json").read_text())["prompt_sha256"] == entry["prompt_sha256"]
    previous = PREVIOUS / case.name
    assert digest(previous / "task.txt") == entry["input_sha256"]
    assert digest(previous / "registered-criteria.json") == entry["registered_criteria_sha256"]
    original_folder = (previous / "task.txt").read_text().splitlines()[0].split()[-1]
    original_folder = str(Path(original_folder.removesuffix(".")).parent)
    receipt = json.loads((previous / "events.jsonl").read_text().splitlines()[0])
    old_python = receipt["task"]["acceptance_criteria"][0]["argv"][0]
    old_root = str(Path(receipt["task"]["acceptance_criteria"][0]["argv"][2]).parents[4])
    new_root = str(TASKS.parents[1])

    def relocate(text):
        return text.replace(original_folder, str(case)).replace(old_python, sys.executable).replace(old_root, new_root)

    checks = json.loads(relocate((previous / "registered-criteria.json").read_text()))
    prompt = relocate((previous / "task.txt").read_text())
    assert (case / "task.txt").read_text() == prompt
    write(case / "registered-criteria.json", checks)
    options = ["--review-before-completion", "--format-on-closeout", "format",
               "--allow-command", json.dumps(entry["formatter"])]
    for criterion in checks:
        options.extend(["--accept", json.dumps(criterion)])
    for key, value in budget.items():
        options.extend(["--" + key, str(value)])
    return case, prompt, options + entry["model_args"]


def trial(binary, case, provider, prompt, options):
    workspace, data = case / "workspace", case / "state"
    common = ["--workspace", str(workspace), "--data-dir", str(data)]
    key = KEY_NAMES[provider]
    env = {k: v for k, v in os.environ.items() if k == key or k not in KEY_NAMES.values()}
    argv = [str(binary), "run", prompt, *common, *options]
    with (case / "run.log").open("w") as log:
        result = subprocess.run(argv, cwd=workspace, env=env, stdout=log,
                                stderr=subprocess.STDOUT, check=False)
    for layout, filename in (("--events", "events.jsonl"), ("--json", "status.json")):
        with (case / filename).open("w") as stream:
            subprocess.run([binary, "status", *common, layout], cwd=workspace,
                           env=env, stdout=stream, check=True)
    print(f"{case.name} reached a terminal outcome", flush=True)
    with (case / "judge.log").open("w") as log:
        graded = subprocess.run([sys.executable, "-I", BENCH / "grade.py", "judge", "--case", case],
                                stdout=log, stderr=subprocess.STDOUT, check=False)
    grade = json.loads((case / "grade.json").read_text())
    assert graded.returncode == (0 if grade["pass"] else 1)
    assert digest(case / "candidate.diff") == grade["patch_sha256"]
    return {"provider": provider, "cli_exit_code": result.returncode, "grade": grade,
            "metrics": observe(case / "events.jsonl")}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--out", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--source-commit", required=True)
    args = parser.parse_args()
    missing = [key for key in KEY_NAMES.values() if not os.environ.get(key)]
    if missing:
        parser.error("Required environment variables missing: " + ", ".join(missing))
    manifest = json.loads((PREVIOUS / "manifest.json").read_text())
    args.out.mkdir(mode=0o700)
    binary = args.out / "jiguang-frozen"
    shutil.copy2(args.binary, binary)
    jobs = []
    for entry in manifest["cases"]:
        case, prompt, options = configure(args.out, entry, manifest["budget"])
        jobs.append((binary, case, entry["provider"], prompt, options))
        entry["input_sha256"] = digest(case / "task.txt")
        entry["registered_criteria_sha256"] = digest(case / "registered-criteria.json")
    manifest["source_commit"] = args.source_commit
    manifest["binary_sha256"] = digest(binary)
    write(args.out / "manifest.json", manifest)
    with ThreadPoolExecutor(max_workers=len(jobs)) as pool:
        futures = {job[1].name: pool.submit(trial, *job) for job in jobs}
        results = {name: future.result() for name, future in futures.items()}
    assert digest(binary) == manifest["binary_sha256"]
    write(args.out / "matrix.json", results)


if __name__ == "__main__":
    main()
