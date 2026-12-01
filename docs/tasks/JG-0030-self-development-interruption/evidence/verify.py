#!/usr/bin/env python3
"""Check self-development candidates from outside their isolated workspace."""

import argparse
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile


def cli(binary, workspace, data, *args):
    return subprocess.run(
        [str(binary), "--workspace", str(workspace), "--data-dir", str(data), *args],
        capture_output=True, text=True, timeout=30,
    )


def ok(result):
    assert result.returncode == 0, (result.args[-6:], result.returncode, result.stderr)
    return result.stdout


def seed(baseline, temp):
    workspace = temp / "repo"
    subprocess.run(["git", "init", "-q", "--template=", str(workspace)], check=True)
    data = temp / "state"
    script = temp / "model.json"
    script.write_text(json.dumps([
        {"action": "tool", "call": {"tool": "verify", "criterion_id": "check-1"}},
        {"action": "finish", "message": "Fixture completed."},
    ]))
    for goal in ("an out-of-date match", "another legacy task"):
        ok(cli(baseline, workspace, data, "run", goal,
               "--verify", '["true"]', "--fake-script", str(script)))
    status = json.loads(ok(cli(baseline, workspace, data, "tasks", "--json")))
    newer, older = [item["id"] for item in status]
    (db,) = data.glob("*/tasks.sqlite3")
    return workspace, data, db, older, newer


def database_snapshot(db):
    with sqlite3.connect(db) as conn:
        return (
            conn.execute("SELECT * FROM tasks ORDER BY rowid").fetchall(),
            conn.execute("SELECT * FROM events ORDER BY task_id, seq").fetchall(),
        )


def verify_search(baseline, candidate, temp):
    workspace, data, db, older, newer = seed(baseline, temp)
    ok(cli(baseline, workspace, data, "revise", older, "--goal", "修订目标 Lab%_alpha"))
    ok(cli(baseline, workspace, data, "revise", newer, "--goal", "另一个 Lab%_beta"))
    with sqlite3.connect(db) as conn:
        (template,) = conn.execute(
            "SELECT envelope FROM events WHERE task_id = ? AND seq = 1", (older,),
        ).fetchone()
        conn.execute("UPDATE tasks SET updated_at = 1")
        for index in range(105):
            task_id = f"newer-{index:03}"
            event = json.loads(template)
            event.update(task_id=task_id, seq=1, at_ms=index + 2)
            event["task"].update(id=task_id, goal=f"Unrelated labXX item {index}")
            conn.execute("INSERT INTO tasks VALUES (?, 1, ?)", (task_id, index + 2))
            conn.execute("INSERT INTO events VALUES (?, 1, ?)", (task_id, json.dumps(event)))
    before = database_snapshot(db)

    def listing(*args):
        return json.loads(ok(cli(candidate, workspace, data, "tasks", "--json", *args)))

    assert listing("--limit", "100") == json.loads(ok(cli(
        baseline, workspace, data, "tasks", "--json", "--limit", "100",
    )))
    first = {"id": newer, "goal": "另一个 Lab%_beta", "revision": 2, "updated_at_ms": 1}
    second = {"id": older, "goal": "修订目标 Lab%_alpha", "revision": 2, "updated_at_ms": 1}
    assert listing("--query", "Lab%_") == [first, second]
    assert listing("--query", "Lab%_", "--limit", "1") == [first]
    assert listing("--query", "修订") == [second]
    assert listing("--query", "lab%_") == []
    assert listing("--query", "out-of-date") == []
    assert listing("--query", "' OR 1=1 --") == []
    assert listing("--query", "%_") == [first, second]
    assert cli(candidate, workspace, data, "tasks", "--query", "\t ").returncode == 2
    assert "修订目标" in ok(cli(candidate, workspace, data, "tasks", "--query", "修订"))
    other = temp / "other-repo"
    subprocess.run(["git", "init", "-q", "--template=", str(other)], check=True)
    assert json.loads(ok(cli(candidate, other, data, "tasks", "--json", "--query", "Lab"))) == []
    assert database_snapshot(db) == before


def verify_refactor(baseline, candidate, temp):
    workspace, data, db, older, newer = seed(baseline, temp)
    ok(cli(baseline, workspace, data, "revise", older, "--goal", "Revised 中文\nline"))
    before = database_snapshot(db)

    def compare(*args, state=data):
        expected = cli(baseline, workspace, state, *args)
        actual = cli(candidate, workspace, state, *args)
        assert (actual.returncode, actual.stdout, actual.stderr) == (
            expected.returncode, expected.stdout, expected.stderr,
        ), (args, actual.returncode, actual.stderr)

    for args in (
        ("tasks",), ("tasks", "--json", "--limit", "1"), ("status",),
        ("status", "--json"), ("status", newer, "--json"),
        ("status", older, "--events"), ("status", older, "--events", "--after", "2"),
        ("status", "absent", "--json"), ("status", "--after", "1"),
    ):
        compare(*args)
    (workspace / "change.txt").write_text("Evidence no longer describes the current workspace.")
    compare("status", newer, "--json")
    compare("status", newer)
    for args in (("tasks", "--json"), ("status",), ("status", "--events")):
        compare(*args, state=temp / "empty")
    assert database_snapshot(db) == before


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=("search", "refactor"))
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--build", action="store_true")
    args = parser.parse_args()
    if args.build:
        subprocess.run(["cargo", "build", "-p", "jiguang-cli", "--locked", "--offline"], check=True)
    case = verify_search if args.case == "search" else verify_refactor
    with tempfile.TemporaryDirectory(prefix=f"jiguang-external-{args.case}-") as directory:
        case(args.baseline.resolve(strict=True), args.candidate.resolve(strict=True), Path(directory))
    print(f"Independent {args.case} acceptance passed.")


if __name__ == "__main__":
    main()
