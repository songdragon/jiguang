"""Reproduce the rejected Fake CLI launch without using model quota."""

import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def run_case(binary, workspace, script, state, register_check):
    cli = [binary, "--workspace", str(workspace), "--data-dir", str(state)]
    launch = ["run", "Search for the literal", "--fake-script", str(script)]
    if register_check:
        launch += ["--verify", '["true"]']
    result = subprocess.run(cli + launch, capture_output=True, text=True)
    status = subprocess.run(cli + ["status", "--events"], capture_output=True, text=True)
    return result, status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = str(parser.parse_args().binary.resolve())

    with tempfile.TemporaryDirectory(prefix="jiguang-fixture-") as directory:
        root = Path(directory)
        workspace = root / "workspace"
        subprocess.run(["git", "init", "-q", str(workspace)], check=True)
        (workspace / "sample.txt").write_text("the needle is here\n", encoding="utf-8")
        script = root / "fake.json"
        actions = [
            {"action": "tool", "call": {"tool": "search", "query": "needle"}},
            {"action": "finish", "message": "Finished searching."},
        ]
        script.write_text(json.dumps(actions), encoding="utf-8")
        rejected, empty_status = run_case(binary, workspace, script, root / "omitted", False)
        assert rejected.returncode == 2, rejected.stderr
        assert "--verify <JSON_ARGV>" in rejected.stderr, rejected.stderr
        assert empty_status.returncode == 2, empty_status.stderr
        assert "This workspace has no tasks." in empty_status.stderr, empty_status.stderr

        actions.insert(1, {"action": "tool", "call": {"tool": "verify", "criterion_id": "check-1"}})
        script.write_text(json.dumps(actions), encoding="utf-8")
        accepted, events = run_case(binary, workspace, script, root / "registered", True)
        assert accepted.returncode == events.returncode == 0, (accepted.stderr, events.stderr)
        assert "Run outcome: Completed" in accepted.stdout, accepted.stdout
        records = [json.loads(line) for line in events.stdout.splitlines()]
        assert records[0]["kind"] == "task_created", records[0]
        search = next(record for record in records if record["kind"] == "tool_finished")
        assert "sample.txt:1:the needle is here" in search["result"]["output"], search

    print("Omitted check: run=2 (missing --verify), status=2 (no task)")
    print("Registered check: run=0 (Completed), status=0 (search output in JSONL)")


if __name__ == "__main__":
    main()
