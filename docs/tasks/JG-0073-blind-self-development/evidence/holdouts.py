"""Independent CLI checks. Use only after freezing the submitted patch."""

import json
import sqlite3

from public_checks import first_runs, succeeded


def event_pages(fixture):
    task, first, second = first_runs(fixture)
    original = fixture.events(task)
    second_events = [row for row in original if row.get("run_id") == second]
    assert len(second_events) > 2 and original[0]["kind"] == "task_created"
    other = fixture.start("Other task")
    other_events = fixture.events(other)
    [other_run] = {row["run_id"] for row in other_events if row.get("run_id")}
    assert fixture.events(None, "--limit", "1") == other_events[:1]
    assert fixture.events(task, "--limit", "1") == original[:1]
    assert fixture.events(task, "--after", str(original[0]["seq"]), "--limit", "2") == original[1:3]
    assert fixture.events(task, "--run-id", second, "--limit", "1") == second_events[:1]
    assert fixture.events(task, "--run-id", second, "--after", str(second_events[0]["seq"]),
                          "--limit", "2") == second_events[1:3]
    different_id = first.upper() if first.upper() != first else f"{first}x"
    assert fixture.events(task, "--run-id", different_id) == []
    assert fixture.events(task, "--run-id", other_run) == []
    assert fixture.events(task, "--run-id", second, "--after", str(second_events[-1]["seq"])) == []
    assert fixture.events(task, "--after", str(2**64 - 1)) == []
    assert fixture.events(task, "--limit", "500") == original
    for n in ("0", "501", "-2", "abc"):
        assert fixture.result("status", task, "--events", "--limit", n).returncode == 2, n
    for switch, value in (("--limit", "1"), ("--run-id", first)):
        assert fixture.result("status", task, switch, value).returncode == 2, switch
    status = json.loads(succeeded(fixture.result("status", task, "--json")))
    assert status["task"]["id"] == task and status["outcome"] == "completed"
    assert fixture.events(task) == original
    assert fixture.events(other) == other_events

    # A never-selected future envelope is not decoded by the first-page query.
    (database,) = fixture.state.glob("*/tasks.sqlite3")
    with sqlite3.connect(database) as connection:
        connection.execute("INSERT INTO events (task_id, seq, envelope) VALUES (?, ?, ?)",
                           (task, original[-1]["seq"] + 1, '{"kind":"future_event"}'))
    assert fixture.events(task, "--limit", "1") == original[:1]


def text_previews(fixture):
    query = "函数::入口"
    root = fixture.repo / "src"
    root.mkdir()
    start = query + "β" * 350
    middle = "甲" * 210 + query + "γ" * 400 + query + "ζ" * 400
    end = "é" * 350 + query
    exact = "k" * (512 - len(query.encode())) + query
    (root / "code.txt").write_text("\n".join(("ignore", start, middle, end, exact)) + "\n")
    (root / "binary.txt").write_bytes(query.encode() + b"\x00")
    (fixture.repo / "outside.txt").write_text(query + "\n")
    (fixture.repo / ".gitignore").write_text("src/ignored.txt\n")
    (root / "ignored.txt").write_text(query + "\n")

    heading, *rows = fixture.search(query, "src").splitlines()
    assert heading.startswith("Matches: 4."), heading
    assert "files skipped: 1." in heading, heading
    assert len(rows) == 4, rows
    for number, raw, left_cut, right_cut, row in zip(
        (2, 3, 4, 5), (start, middle, end, exact),
        (False, True, True, False), (True, True, False, False), rows, strict=True,
    ):
        expected_prefix = f"src/code.txt:{number}:"
        assert row.startswith(expected_prefix), row
        snippet = row.removeprefix(expected_prefix)
        assert len(snippet.encode()) <= 512 and query in snippet, snippet
        assert snippet.startswith("…") == left_cut and snippet.endswith("…") == right_cut, snippet
        body = snippet.removeprefix("…").removesuffix("…")
        position = raw.index(body)
        assert (position > 0) == left_cut
        assert (position + len(body) < len(raw)) == right_cut
        first = raw.index(query)
        assert position <= first and first + len(query) <= position + len(body)

    long_query = "ø" * 300
    (root / "long.txt").write_text("a" * 700 + long_query + "b" * 700 + "\n")
    heading, match = fixture.search(long_query, "src").splitlines()
    preview = match.removeprefix("src/long.txt:1:")
    assert heading.startswith("Matches: 1.") and preview != match, (heading, match)
    assert preview.startswith("…") and preview.endswith("…"), preview
    assert long_query[:64] in preview and len(preview.encode()) <= 512, preview


HOLDOUTS = {"events": event_pages, "search": text_previews}
