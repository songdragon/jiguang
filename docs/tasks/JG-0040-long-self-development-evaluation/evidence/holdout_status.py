"""Independent checks that stay outside the coding workspace."""

import fcntl
import json
import os
from pathlib import Path
import re
import sqlite3
import tempfile

from public_status import cli, entry, run, seed, succeeded, view


def ledger_rows(data):
    (database,) = data.glob("*/tasks.sqlite3")
    with sqlite3.connect(database) as connection:
        return tuple(connection.execute(
            "SELECT task_id, seq, envelope FROM events ORDER BY task_id, seq"
        ))


def state_matrix(baseline, candidate, scratch):
    definitions = [
        ("ok", "Résumé 中文\n\tsecond line\x1b[31m\r\x07", "true"),
        ("bad", "Command returned an error", "false"),
        ("later", "Awaiting its turn", "skip"),
    ]
    repo, data, old = seed(baseline, scratch, definitions)
    script = scratch / "fake.json"
    script.write_text(json.dumps([
        {"action": "tool", "call": {"tool": "verify", "criterion_id": "check-1"}},
        {"action": "finish", "message": "Ready"},
    ]))
    succeeded(cli(baseline, repo, data, "run", "More recent task", "--verify", '["true"]',
                  "--fake-script", script))
    before = ledger_rows(data)
    assert view(candidate, repo, data)["task_id"] != old
    assert view(candidate, repo, data, old)["checks"] == [
        entry("ok", definitions[0][1], "verified"),
        entry("bad", definitions[1][1], "missing", "failed"),
        entry("later", definitions[2][1], "missing", "not_run"),
    ]
    text = succeeded(cli(candidate, repo, data, "status", old, "--checks"))
    assert "\x1b" not in text and "\r" not in text and "\x07" not in text
    line, = [line for line in text.splitlines() if "Résumé" in line]
    assert "second line" in line and "verified" in line.lower()
    assert "\n" not in line and "\t" not in line
    with (repo / ".git/jiguang.lock").open("r+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        assert view(candidate, repo, data, old)["workspace_locked"] is True
    marker = repo / "work.txt"
    marker.unlink()
    os.mkfifo(marker)
    try:
        unknown = view(candidate, repo, data, old)
        assert unknown["snapshot_error"] and unknown["checks"] == [
            entry(id, requirement, "unknown") for id, requirement, _ in definitions
        ]
        assert "snapshot" in succeeded(cli(candidate, repo, data, "status", old, "--checks")).lower()
    finally:
        marker.unlink()
        marker.write_text("original\n")
    assert ledger_rows(data) == before
    succeeded(cli(baseline, repo, data, "revise", old, "--goal", "Revise the task"))
    revised = view(candidate, repo, data, old)
    assert revised["task_revision"] == 2
    assert revised["checks"][0] == entry("ok", definitions[0][1], "missing", "task_revised")


def pending_write(baseline, candidate, scratch, fault):
    definitions = [("ok", "Current evidence", "true"), ("later", "Awaiting delivery", "skip")]
    repo, data, task = seed(baseline, scratch, definitions)
    (database,) = data.glob("*/tasks.sqlite3")
    with sqlite3.connect(database) as connection:
        connection.executescript(fault)
    script = scratch / "fake.json"
    script.write_text(json.dumps([{"action": "tool", "call": {
        "tool": "write_file", "path": "pending.txt", "contents": "written\n", "expected_sha256": None,
    }}]))
    interrupted = cli(baseline, repo, data, "resume", task, "--fake-script", script)
    assert interrupted.returncode == 2 and "injected result commit failure after write" in interrupted.stderr, (
        interrupted.returncode, interrupted.stderr,
    )
    assert (repo / "pending.txt").read_text() == "written\n"
    before = ledger_rows(data)
    result = view(candidate, repo, data, task)
    assert result["snapshot_error"] is None
    assert result["checks"] == [entry(id, requirement, "missing", "evidence_unavailable")
                                for id, requirement, _ in definitions]
    assert ledger_rows(data) == before


def scope(repository, initial_commit):
    succeeded(run(["git", "merge-base", "--is-ancestor", initial_commit, "HEAD"], repository))
    tracked = succeeded(run(["git", "diff", "--name-only", initial_commit], repository)).splitlines()
    new = succeeded(run(["git", "ls-files", "--others", "--exclude-standard"], repository)).splitlines()
    changed = sorted(set(tracked + new))
    assert changed and all(path.startswith(("crates/jiguang-cli/src/", "crates/jiguang-cli/tests/"))
                           for path in changed), changed
    assert "crates/jiguang-cli/src/main.rs" in changed
    assert any(path.startswith("crates/jiguang-cli/tests/") for path in changed) or any(
        path.endswith(".rs") and re.search(r"^\+\s*#\[(?:\w+::)?test\]", succeeded(
            run(["git", "diff", initial_commit, "--", path], repository)
        ), re.MULTILINE) for path in changed
    ), "Add an executable regression test."
    return changed


def run_holdout(baseline, candidate, fault):
    for check in (state_matrix, pending_write):
        with tempfile.TemporaryDirectory(prefix="jiguang-check-view-holdout-") as tmp:
            scratch = Path(tmp)
            if check == pending_write:
                check(baseline, candidate, scratch, fault)
            else:
                check(baseline, candidate, scratch)
