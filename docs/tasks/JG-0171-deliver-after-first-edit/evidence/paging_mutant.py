#!/usr/bin/env python3
"""Apply the same registered paging fault to a saved candidate without rerunning its agent."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0153-repair-reservation-and-regression-contract/evidence"))
from review_counterexample import bench, disable_later_runs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "patch", "target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    grade = json.loads(args.patch.with_name("grade.json").read_text())
    patch_sha = sha256(args.patch.read_bytes()).hexdigest()
    assert grade["pass"] and grade["patch_sha256"] == patch_sha
    bench.prepare("events", args.out)
    args.target.mkdir(parents=True, exist_ok=True)
    (args.out / "target").symlink_to(args.target, target_is_directory=True)
    repo = args.out / "workspace"
    subprocess.run(["git", "apply", args.patch], cwd=repo, check=True)
    disable_later_runs(repo, all_occurrences=True)
    argv = ["cargo", "test", "-p", "jiguang-cli", "--test", "event_pages",
            *bench.cargo_args(args.out)]
    test = subprocess.run(argv, cwd=repo, capture_output=True, text=True, timeout=240)
    log = test.stdout + test.stderr
    (args.out / "mutation.log").write_text(log)
    failures = re.findall(r"^test (.+) \.\.\. FAILED$", test.stdout, re.MULTILINE)
    if test.returncode == 0:
        assert re.search(r"test result: ok\. [1-9][0-9]* passed;", test.stdout), log
    else:
        assert test.returncode == 101 and failures and "panicked at" in test.stdout, log
    (args.out / "probe").mkdir()
    fixture = bench.WorkspaceFixture(bench.binary(args.out), args.out / "probe")
    task = fixture.start("First run")
    (fixture.repo / "drift.txt").write_text("Invalidate the earlier check.\n")
    fixture.resume(task)
    events = fixture.events(task)
    first, second = (event["run_id"] for event in events if event["kind"] == "run_started")
    assert fixture.events(task, "--run-id", first, "--limit", "1")
    assert not fixture.events(task, "--run-id", second, "--limit", "1")
    result = {"patch_sha256": patch_sha, "negative_probe_observed_fault": True,
              "regression_rejects_mutant": bool(failures), "failing_tests": failures}
    (args.out / "result.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
