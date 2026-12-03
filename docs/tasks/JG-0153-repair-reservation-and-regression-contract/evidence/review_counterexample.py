#!/usr/bin/env python3
"""Check the reviewer's same-task run-filtering finding with a disposable mutation."""

import argparse
from contextlib import redirect_stdout
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

from review_replay import CASE, bench


def disable_later_runs(workspace, *, all_occurrences=False):
    storage = workspace / "crates/jiguang-platform/src/storage/sqlite.rs"
    old = "AND (?3 IS NULL OR json_extract(envelope, '$.run_id') = ?3)"
    new = """AND (?3 IS NULL OR (json_extract(envelope, '$.run_id') = ?3 AND ?3 = (
                       SELECT json_extract(first.envelope, '$.run_id') FROM events AS first
                       WHERE first.task_id = ?1 AND json_extract(first.envelope, '$.kind') = 'run_started'
                       ORDER BY first.seq LIMIT 1
                   )))"""
    source = storage.read_text()
    assert old in source and (all_occurrences or source.count(old) == 1)
    storage.write_text(source.replace(old, new))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--target", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    patch = CASE / "candidate.diff"
    original = json.loads((CASE / "grade.json").read_text())
    patch_hash = sha256(patch.read_bytes()).hexdigest()
    assert original["pass"] and original["patch_sha256"] == patch_hash
    bench.prepare("events", args.out)
    if args.target:
        (args.out / "target").symlink_to(args.target, target_is_directory=True)
    workspace = args.out / "workspace"
    subprocess.run(["git", "apply", patch], cwd=workspace, check=True)
    disable_later_runs(workspace)
    with redirect_stdout(sys.stderr):
        bench.regression(args.out, "events")
        binary = bench.binary(args.out)
    fixture_dir = args.out / "probe"
    fixture_dir.mkdir()
    fixture = bench.WorkspaceFixture(binary, fixture_dir)
    task = fixture.start("First run of the fixture")
    (fixture.repo / "drift.txt").write_text("Invalidate the prior verification.\n")
    fixture.resume(task)
    events = fixture.events(task)
    first, second = (event["run_id"] for event in events if event["kind"] == "run_started")
    first_page = [row for row in events if row.get("run_id") == first][:1]
    second_page = [row for row in events if row.get("run_id") == second][:1]
    assert first_page and second_page
    assert fixture.events(task, "--run-id", first, "--limit", "1") == first_page
    actual = fixture.events(task, "--run-id", second, "--limit", "1")
    assert actual == [], actual
    print(json.dumps({"source_patch_sha256": patch_hash, "delivered_regression_passes_mutation": True,
                      "same_task_second_run_expected_seq": second_page[0]["seq"],
                      "same_task_second_run_actual_page": actual}, indent=2))


if __name__ == "__main__":
    main()
