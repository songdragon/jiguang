#!/usr/bin/env python3
"""Run the unchanged event-pages regression repeatedly in isolated workspaces."""

import argparse
from hashlib import sha256
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
SCRIPT = TASKS / "JG-0073-blind-self-development/evidence/grade.py"
SPEC = importlib.util.spec_from_file_location("frozen_grade", SCRIPT)
grade = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(grade)


def repeat(case, count):
    workspace = case / "workspace"
    cargo = [
        "cargo", "test", "-p", "jiguang-cli", "--test", "event_pages",
        "--locked", "--offline", "--target-dir", str(case / "target"), "--",
    ]
    # Cargo prepares the same test harness and CLI that the frozen grading script uses.
    attempts = []
    for _ in range(count):
        run = subprocess.run([*cargo, "--quiet"], cwd=workspace, text=True,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=180)
        details = re.search(r"panicked at (?:crates/jiguang-cli/)?tests/event_pages\.rs:(\d+):", run.stdout)
        attempts.append({"exit_code": run.returncode,
                         "assertion_line": int(details[1]) if details else None})
        if run.returncode and details is None:
            print(run.stdout, file=sys.stderr)
            raise SystemExit("Regression command failed outside a test assertion")
    return attempts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", required=True, type=Path)
    parser.add_argument("--patch", required=True, type=Path)
    parser.add_argument("--repeat", type=int, default=10)
    parser.add_argument("--prepared-case", action="store_true", help="Reuse the already-graded case.")
    args = parser.parse_args()
    case = args.case.resolve()
    patch = args.patch.resolve()
    if not args.prepared_case:
        grade.prepare("events", case)
        subprocess.run(["git", "apply", str(patch)], cwd=case / "workspace", check=True)
    _, actual = grade.migration.paths_and_patch(case / "workspace")
    assert actual.encode() == patch.read_bytes(), "The repeated run needs the exact frozen patch"
    results = repeat(case, args.repeat)
    passed = sum(result["exit_code"] == 0 for result in results)
    print(json.dumps({"commit": grade.PIN, "patch_sha256": sha256(patch.read_bytes()).hexdigest(),
                      "passes": passed, "failures": len(results) - passed, "runs": results}, indent=2))


if __name__ == "__main__":
    main()
