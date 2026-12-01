#!/usr/bin/env python3
"""Check task discovery against a populated, pre-feature CLI ledger."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile


def cli(binary, root, data, *args, expected=0):
    result = subprocess.run(
        [str(binary), "--workspace", str(root), "--data-dir", str(data), *args],
        env={name: value for name, value in os.environ.items() if name in {"PATH", "HOME", "TMPDIR"}},
        text=True, capture_output=True, timeout=30,
    )
    assert result.returncode == expected, (args, result.returncode, result.stderr)
    return result.stdout


def check(baseline, candidate, directory):
    root = directory / "repo"
    root.mkdir()
    subprocess.run(["git", "init", "-q", str(root)], check=True)
    empty_data = directory / "empty-data"
    assert json.loads(cli(candidate, root, empty_data, "tasks", "--json")) == []
    cli(candidate, root, empty_data, "tasks")
    data = directory / "data"
    script = directory / "fake.json"
    script.write_text(json.dumps([
        {"action": "tool", "call": {"tool": "verify", "criterion_id": "check-1"}},
        {"action": "finish", "message": "Fixture finished."},
    ]), encoding="utf-8")

    def start(goal):
        cli(baseline, root, data, "run", goal, "--verify", '["true"]', "--fake-script", str(script))
        status = json.loads(cli(baseline, root, data, "status", "--json"))
        return status["task"]["id"]

    older = start("First goal")
    newer = start("Second goal")
    (db_path,) = data.glob("*/tasks.sqlite3")
    with sqlite3.connect(db_path) as db:
        db.execute("UPDATE tasks SET updated_at = 123")
    assert json.loads(cli(baseline, root, data, "status", "--json"))["task"]["id"] == newer
    rows = json.loads(cli(candidate, root, data, "tasks", "--limit", "1", "--json"))
    assert rows == [{"id": newer, "goal": "Second goal", "revision": 1, "updated_at_ms": 123}]

    current_goal = "Revised goal 中文\nfollow-up\x1b[0m"
    cli(baseline, root, data, "revise", older, "--goal", current_goal)
    with sqlite3.connect(db_path) as db:
        event_count, = db.execute("SELECT count(*) FROM events").fetchone()
        updated_at, = db.execute("SELECT updated_at FROM tasks WHERE id = ?", (older,)).fetchone()
    rows = json.loads(cli(candidate, root, data, "tasks", "--json"))
    assert rows == [
        {"id": older, "goal": current_goal, "revision": 2, "updated_at_ms": updated_at},
        {"id": newer, "goal": "Second goal", "revision": 1, "updated_at_ms": 123},
    ]
    output = cli(candidate, root, data, "tasks", "--limit", "100")
    assert output.index(older) < output.index(newer)
    assert "Revised goal 中文" in output and "\x1b" not in output
    for limit in ("0", "101"):
        cli(candidate, root, data, "tasks", "--limit", limit, expected=2)
    other = directory / "other-workspace"
    subprocess.run(["git", "init", "-q", str(other)], check=True)
    assert json.loads(cli(candidate, other, data, "tasks", "--json")) == []
    with sqlite3.connect(db_path) as db:
        assert db.execute("SELECT count(*) FROM events").fetchone() == (event_count,)
        ready_ids = add_legacy_ready_tasks(db, newer)

    rows = json.loads(cli(candidate, root, data, "tasks", "--json"))
    assert [row["id"] for row in rows] == [older, newer, *ready_ids[:18]]
    rows = json.loads(cli(candidate, root, data, "tasks", "--json", "--limit", "100"))
    assert [row["id"] for row in rows] == [older, newer, *ready_ids]


def add_legacy_ready_tasks(db, template_id):
    (created,) = db.execute(
        "SELECT envelope FROM events WHERE task_id = ? AND seq = 1", (template_id,)
    ).fetchone()
    event = json.loads(created)
    ready_ids = []
    for timestamp in range(21, 0, -1):
        task_id = f"legacy-ready-{timestamp}"
        ready_ids.append(task_id)
        event.update(task_id=task_id, at_ms=timestamp)
        event["task"].update(id=task_id, goal=f"Ready task {timestamp}")
        db.execute("INSERT INTO tasks VALUES (?, 1, ?)", (task_id, timestamp))
        db.execute("INSERT INTO events VALUES (?, 1, ?)", (task_id, json.dumps(event)))
    return ready_ids


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--build", action="store_true", help="build the candidate in the current directory")
    args = parser.parse_args()
    if args.build:
        subprocess.run(["cargo", "build", "-p", "jiguang-cli", "--locked", "--offline"], check=True)
    with tempfile.TemporaryDirectory(prefix="jiguang-task-list-") as directory:
        check(args.baseline.resolve(strict=True), args.candidate.resolve(strict=True), Path(directory))
    print("Task discovery passed legacy ledger, revision, ordering, limits, and workspace isolation checks.")


if __name__ == "__main__":
    main()
