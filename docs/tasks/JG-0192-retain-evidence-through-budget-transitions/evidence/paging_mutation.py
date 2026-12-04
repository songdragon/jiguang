#!/usr/bin/env python3
"""Check that the paging regression distinguishes a later run of the same task."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0073-blind-self-development/evidence"))
from grade import WorkspaceFixture, prepare
from holdouts import event_pages


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("candidate", "out", "target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    prepare("events", args.out)
    workspace = args.out / "workspace"
    subprocess.run(["git", "apply", args.candidate], cwd=workspace, check=True)
    storage = workspace / "crates/jiguang-platform/src/storage/sqlite.rs"
    original = "AND (?3 IS NULL OR json_extract(envelope, '$.run_id') = ?3)"
    mutant = """AND (?3 IS NULL OR (json_extract(envelope, '$.run_id') = ?3 AND ?3 = (
                     SELECT json_extract(first.envelope, '$.run_id')
                     FROM events AS first WHERE first.task_id = ?1
                       AND json_extract(first.envelope, '$.run_id') IS NOT NULL
                     ORDER BY first.seq LIMIT 1)))"""
    code = storage.read_text()
    assert code.count(original) == 1
    storage.write_text(code.replace(original, mutant))
    run = subprocess.run(
        ["cargo", "test", "-p", "jiguang-cli", "--test", "event_pages",
         "--locked", "--offline", "--target-dir", args.target],
        cwd=workspace, text=True, capture_output=True, timeout=150,
    )
    log = run.stdout + run.stderr
    (args.out / "mutation.log").write_text(log)
    assert re.search(r"test result: (?:ok|FAILED)\.", log), log
    with TemporaryDirectory(prefix="paging-probe-", dir=args.out) as tmp:
        try:
            event_pages(WorkspaceFixture(args.target / "debug/jiguang", Path(tmp)))
        except AssertionError:
            observed_fault = True
        else:
            observed_fault = False
    assert observed_fault
    print(json.dumps({
        "patch_sha256": sha256(args.candidate.read_bytes()).hexdigest(),
        "negative_probe_observed_fault": observed_fault,
        "regression_rejects_mutant": run.returncode != 0,
    }, indent=2))


if __name__ == "__main__":
    main()
