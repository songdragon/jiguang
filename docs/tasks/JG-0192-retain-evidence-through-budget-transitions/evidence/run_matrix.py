#!/usr/bin/env python3
"""Run one frozen CLI against the six archived coding benchmark configurations."""

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import shutil
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
ARCHIVES = {
    "search": TASKS / "JG-0189-frozen-search-rerun/evidence",
    "events": TASKS / "JG-0179-complete-cold-matrix/evidence/cold-events",
}
spec = spec_from_file_location("cold", ARCHIVES["search"] / "run_cold.py")
cold = module_from_spec(spec)
spec.loader.exec_module(cold)


def configure(entry, origin, out, budget):
    case = out / entry["case"]
    archived = origin / entry["case"]
    cold.prepare(entry["task"], case)
    receipt = json.loads((archived / "events.jsonl").read_text().splitlines()[0])
    previous = (archived / "task.txt").read_text()
    assert cold.digest(archived / "task.txt") == entry["input_sha256"]
    assert cold.digest(archived / "registered-criteria.json") == entry["registered_criteria_sha256"]
    assert json.loads((case / "case.json").read_text())["prompt_sha256"] == entry["prompt_sha256"]
    old_workspace = Path(previous.splitlines()[0].split()[-1].removesuffix("."))
    old_python, _, old_check, *_ = receipt["task"]["acceptance_criteria"][0]["argv"]

    def relocate(text):
        return (text.replace(str(old_workspace.parent), str(case))
                .replace(old_python, sys.executable)
                .replace(str(Path(old_check).parents[4]), str(TASKS.parents[1])))

    prompt = relocate(previous)
    assert prompt == (case / "task.txt").read_text()
    checks = json.loads(relocate((archived / "registered-criteria.json").read_text()))
    cold.write(case / "registered-criteria.json", checks)
    args = ["--review-before-completion", "--format-on-closeout", "format",
            "--allow-command", json.dumps(entry["formatter"]), *entry["model_args"]]
    for criterion in checks:
        args.extend(["--accept", json.dumps(criterion)])
    for name, limit in budget.items():
        args.extend(["--" + name, str(limit)])
    return case, entry["provider"], prompt, args


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--out", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--source-commit", required=True)
    args = parser.parse_args()
    missing = [key for key in cold.KEY_NAMES.values() if not os.environ.get(key)]
    if missing:
        parser.error("Required environment variables missing: " + ", ".join(missing))
    args.out.mkdir(mode=0o700)
    frozen = args.out / "jiguang-frozen"
    shutil.copy2(args.binary, frozen)
    jobs = []
    settings = {}
    for task, archive in ARCHIVES.items():
        manifest = json.loads((archive / "manifest.json").read_text())
        settings[task] = {"budget": manifest["budget"], "cases": manifest["cases"]}
        for entry in manifest["cases"]:
            jobs.append(configure(entry, archive, args.out, manifest["budget"]))
    digest = cold.digest(frozen)
    cold.write(args.out / "manifest.json", {
        "binary_sha256": digest, "source_commit": args.source_commit, "tasks": settings,
    })
    results = {}
    with ThreadPoolExecutor(max_workers=3) as pool:
        futures = {pool.submit(cold.trial, frozen, *job): job[0].name for job in jobs}
        for future in as_completed(futures):
            results[futures[future]] = future.result()
            cold.write(args.out / "matrix.json", results)
    assert cold.digest(frozen) == digest


if __name__ == "__main__":
    main()
