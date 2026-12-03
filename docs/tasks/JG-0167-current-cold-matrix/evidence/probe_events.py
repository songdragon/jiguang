#!/usr/bin/env python3
"""Test the recorded same-task pagination mutant against a delivered test."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys


sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0153-repair-reservation-and-regression-contract/evidence"))
from review_counterexample import bench, disable_later_runs


def probe(patch, directory):
    bench.prepare("events", directory)
    workspace = directory / "workspace"
    subprocess.run(["git", "apply", patch], cwd=workspace, check=True)
    disable_later_runs(workspace)
    result = subprocess.run(
        ["cargo", "test", "-p", "jiguang-cli", "--test", "event_pages", *bench.cargo_args(directory)],
        cwd=workspace, capture_output=True, text=True, timeout=240,
    )
    (directory / "regression.log").write_text(result.stdout + result.stderr)
    assert result.returncode == 0 and "test result: ok. 1 passed" in result.stdout, result.stdout
    built = directory / "target/debug/jiguang"
    probe_directory = directory / "probe"
    probe_directory.mkdir()
    fixture = bench.WorkspaceFixture(built, probe_directory)
    task = fixture.start("First run")
    (fixture.repo / "drift.txt").write_text("Invalidate the previous verification.\n")
    fixture.resume(task)
    events = fixture.events(task)
    first, second = [event["run_id"] for event in events if event["kind"] == "run_started"]
    expected_first = [row for row in events if row.get("run_id") == first][:1]
    expected_second = [row for row in events if row.get("run_id") == second][:1]
    assert expected_first and expected_second
    assert fixture.events(task, "--run-id", first, "--limit", "1") == expected_first
    actual = fixture.events(task, "--run-id", second, "--limit", "1")
    assert actual == [], actual
    return {
        "patch_sha256": sha256(patch.read_bytes()).hexdigest(),
        "regression_passed_with_mutation": True,
        "same_task_second_run_expected_seq": expected_second[0]["seq"],
        "same_task_second_run_actual_page": actual,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--patch", type=lambda p: Path(p).resolve(), required=True)
    parser.add_argument("--out", type=lambda p: Path(p).resolve(), required=True)
    args = parser.parse_args()
    print(json.dumps(probe(args.patch, args.out), indent=2))
