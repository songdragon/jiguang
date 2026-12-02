#!/usr/bin/env python3
"""Rebuild and compare pre-write requests from settled public-task ledgers."""

import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0037-source-retention" / "evidence"))
from measure_visibility import analyze


def extract(case, destination):
    database, = (case / "state").glob("*/tasks.sqlite3")
    with closing(sqlite3.connect(database.as_uri() + "?mode=rw", uri=True)) as connection:
        connection.execute("PRAGMA query_only = ON")
        task, = connection.execute("SELECT id FROM tasks").fetchone()
        rows = connection.execute(
            "SELECT envelope FROM events WHERE task_id = ? ORDER BY seq", (task,),
        ).fetchall()
    destination.mkdir()
    events = destination / "events.jsonl"
    events.write_text("".join(row + "\n" for (row,) in rows))
    return events, database.parent / task / "private-model-replay"


def summarize_case(case, out, runner):
    source = out / case.name
    events, private_replay = extract(case, source)
    results = {}
    env = os.environ.copy()
    env.pop("JIGUANG_JG0067_EXPERIMENT", None)
    env.pop("JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH", None)
    for mode in ("reference", "source", "repeated"):
        wire = source / mode
        wire.mkdir()
        if mode != "reference":
            env["JIGUANG_JG0067_EXPERIMENT"] = mode
            env["JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH"] = "1"
        subprocess.run([runner, events, private_replay, wire], env=env, check=True)
        results[mode] = analyze(source, wire, require_original_length=(mode == "reference"))
    return results


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--runner", type=Path, required=True)
    cli.add_argument("--out", type=Path, required=True)
    cli.add_argument("cases", type=Path, nargs="+")
    args = cli.parse_args()
    out = args.out.resolve()
    out.mkdir(mode=0o700)
    results = {
        case.name: summarize_case(case.resolve(), out, args.runner.resolve())
        for case in args.cases
    }
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
