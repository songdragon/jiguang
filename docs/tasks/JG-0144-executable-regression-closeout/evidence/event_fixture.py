#!/usr/bin/env python3
"""Validate the projected CLI and event contract with a real local Fake run."""

import argparse
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def run(binary, root, source):
    workspace = root / "workspace"
    workspace.mkdir(parents=True)
    subprocess.run(["git", "init", "-q", workspace], check=True)
    (workspace / "fixture.txt").write_text(source)
    script = root / "fake.json"
    script.write_text(json.dumps([
        {"action": "tool", "call": {"tool": "search", "query": "fixture-needle", "path": None}},
        {"action": "tool", "call": {"tool": "verify", "criterion_id": "fixture"}},
        {"action": "finish", "message": "Fixture executed."},
    ]))
    cli = [binary, "--workspace", workspace, "--data-dir", root / "state"]
    criterion = {"id": "fixture", "requirement": "Check the fixture workspace.", "argv": ["true"]}
    launch = subprocess.run([*cli, "run", "Read fixture.txt", "--accept", json.dumps(criterion),
                             "--fake-script", script], check=True, capture_output=True, timeout=30)
    try:
        json.loads(launch.stdout)
    except ValueError:
        pass
    else:
        raise AssertionError("run stdout unexpectedly contains a JSON document")
    raw = subprocess.check_output([*cli, "status", "--events"], timeout=10)
    records = [json.loads(line) for line in raw.splitlines()]
    started, = [event for event in records if event["kind"] == "tool_started"
                and event["intent"]["call"]["tool"] == "search"]
    finished, = [event for event in records if event["kind"] == "tool_finished"
                 and event["execution_id"] == started["intent"]["execution_id"]]
    assert started["seq"] < finished["seq"]
    assert "intent" not in finished
    assert finished["result"]["status"] == "ok"
    assert any(event["kind"] == "tool_finished" and
               (event["result"].get("verification_evidence") or {}).get("criterion_id") == "fixture"
               for event in records)
    return finished["result"]["output"]


def assert_presence(output):
    assert any(row.startswith("fixture.txt:1:") and "fixture-needle" in row
               for row in output.splitlines()), "durable search result is missing the literal"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with TemporaryDirectory(prefix="jg144-") as temporary:
        root = Path(temporary)
        positive = run(args.binary, root / "positive", "visible fixture-needle\n")
        negative = run(args.binary, root / "negative", "the literal is absent\n")
    assert_presence(positive)
    try:
        assert_presence(negative)
    except AssertionError:
        rejected = True
    else:
        rejected = False
    assert rejected
    print(json.dumps({"tested_tool": "search", "event_pair_verified": True, "run_stdout_json": False,
                      "positive_passed": True, "negative_rejected": rejected,
                      "positive_output": positive, "negative_output": negative}, indent=2))


if __name__ == "__main__":
    main()
