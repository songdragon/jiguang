#!/usr/bin/env python3
"""Require ten fresh event pagination regressions and report a witnessed order mismatch."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import NamedTemporaryFile

TARGET = "crates/jiguang-cli/tests/event_pages.rs"
ATTEMPTS = 10
COMMAND = ["cargo", "test", "-p", "jiguang-cli", "--test", "event_pages"]
EVENT = re.compile(r'"run_id": String\("([a-f0-9-]{36})"\), "schema_version": Number\(\d+\), "seq": Number\((\d+)\)')


def witness(log, source):
    """Condense the original Rust test assertion values."""
    failed_at = re.search(r"^thread [^\n]* panicked at (?:crates/jiguang-cli/)?tests/event_pages\.rs:(\d+):\d+:$",
                          log, re.MULTILINE)
    if not failed_at:
        return None
    rows = source.splitlines()
    try:
        assertion = rows[int(failed_at[1]) - 1]
    except IndexError:
        return None
    if assertion.strip() != "assert_eq!(selected, tagged);":
        return None
    sorts = [index for index, row in enumerate(rows, 1) if row.strip() == "run_ids.sort();"]
    if len(sorts) != 1 or sorts[0] >= int(failed_at[1]):
        return None
    sides = {}
    for line in log.splitlines():
        label, _, value = line.strip().partition(": ")
        if label in ("left", "right"):
            sides[label] = [(run, int(seq)) for run, seq in EVENT.findall(value)]
    left, right = sides.get("left", []), sides.get("right", [])
    if not right or left == right or sorted(left) != sorted(right):
        return None
    chronological = list(dict.fromkeys(run for run, _ in right))
    assembled = list(dict.fromkeys(run for run, _ in left))
    if len(chronological) != 2 or assembled != sorted(chronological) or assembled == chronological:
        return None
    if any(a[1] >= b[1] for a, b in zip(right, right[1:])):
        return None
    return {
        "panic": failed_at[0],
        "source_line": sorts[0],
        "working_example": {
            "pages_contain_same_rows": True,
            "ledger_run_ids_in_sequence": chronological,
            "page_first_seq": left[0][1],
            "ledger_first_seq": right[0][1],
        },
    }


def verify(case):
    workspace = case / "workspace"
    invocations = [*COMMAND, "--locked", "--offline", "--target-dir", case / "target"]
    for attempt in range(1, ATTEMPTS + 1):
        result = subprocess.run(invocations, cwd=workspace, capture_output=True, timeout=120,
                                env={**os.environ, "RUST_BACKTRACE": "1"})
        if not result.returncode:
            continue
        path = workspace / TARGET
        evidence = witness(result.stdout.decode(errors="replace"), path.read_text()) if path.is_file() else None
        if not evidence:
            sys.stdout.buffer.write(result.stdout)
            sys.stderr.buffer.write(result.stderr)
        else:
            with NamedTemporaryFile(prefix="order-assertion-", suffix=".log", dir=case, delete=False) as log:
                log.write(result.stdout)
                log.write(b"\n[stderr]\n")
                log.write(result.stderr)
            print(evidence.pop("panic"))
            print("assertion `left == right` failed: pagination order differs from ledger order")
            observed = evidence["working_example"]
            print(f"left: first assembled seq {observed['page_first_seq']}")
            print(f"right: first ledger seq {observed['ledger_first_seq']}")
            report = {"argv": COMMAND, "exit_code": result.returncode,
                      "stderr": f"Attempt {attempt}/{ATTEMPTS}: assembled pages and ledger have the same rows in different order.",
                      **evidence}
            body = json.dumps(report, separators=(",", ":"))
            if len(body.encode()) <= 640:
                print(f"jiguang-check-invocation: {body}", file=sys.stderr)
        return result.returncode
    print(f"event_pages passed on {ATTEMPTS}/{ATTEMPTS} fresh fixture runs")
    return 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", type=Path, required=True)
    sys.exit(verify(parser.parse_args().case.resolve()))
