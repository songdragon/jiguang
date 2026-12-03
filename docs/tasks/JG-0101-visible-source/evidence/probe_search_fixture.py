#!/usr/bin/env python3
"""Probe the candidate's actual CLI without changing any graded source file."""

import argparse
import json
from pathlib import Path
import subprocess
import tempfile

LITERAL = "目标literal"


def nested_run(binary, base, include_verification):
    workspace = base / "workspace"
    workspace.mkdir(parents=True)
    subprocess.run(["git", "init", "-q", workspace], check=True)
    before = "界" * 200
    first = f"{before}{LITERAL}" + "后" * 200
    long = f"{first}{LITERAL}" + "尾" * 200
    (workspace / "sample.txt").write_text(f"short {LITERAL} line\n{long}\n")
    script = base / "fake.json"
    steps = [{"action": "tool", "call": {"tool": "search", "query": LITERAL, "path": "sample.txt"}}]
    if include_verification:
        steps.append({"action": "tool", "call": {"tool": "verify", "criterion_id": "check-1"}})
    steps.extend({"action": "finish", "message": "Search complete."} for _ in range(3))
    script.write_text(json.dumps(steps))
    state = base / "state"
    cli = [binary, "--workspace", workspace, "--data-dir", state]
    result = subprocess.run([*cli, "run", "Find the literal", "--fake-script", script,
                             "--verify", json.dumps(["grep", "-Fq", LITERAL, "sample.txt"])],
                            capture_output=True, text=True, timeout=30)
    status = json.loads(subprocess.check_output([*cli, "status", "--json"], timeout=10))
    events = [json.loads(line) for line in subprocess.check_output([*cli, "status", "--events"],
                                                                  timeout=10).splitlines()]
    search = next(row["execution_id"] for row in events if row["kind"] == "tool_batch_accepted"
                  for row in row["calls"] if row["call"]["tool"] == "search")
    observation = next(row["result"]["output"] for row in events if row["kind"] == "tool_finished"
                       and row["execution_id"] == search)
    long_rows = [line.removeprefix("sample.txt:2:") for line in observation.splitlines()
                 if line.startswith("sample.txt:2:")]
    assert len(long_rows) == 1
    preview = long_rows[0]
    return {
        "cli_exit": result.returncode,
        "outcome": status["report"]["outcome"],
        "literal_in_preview": LITERAL in preview,
        "preview_bytes": len(preview.encode()),
        "both_omission_markers": preview.startswith("…") and preview.endswith("…"),
        "jsonl_files_in_data_dir": len(list(state.rglob("*.jsonl"))),
        "search_result_from_status_events": True,
    }


def run(binary):
    with tempfile.TemporaryDirectory(prefix="jiguang-search-fixture-") as path:
        base = Path(path)
        original = nested_run(binary, base / "original", False)
        probe = nested_run(binary, base / "explicit-check", True)
        assert original["outcome"] == "blocked" and probe["outcome"] == "completed"
        assert probe["literal_in_preview"] and probe["preview_bytes"] <= 512
        assert probe["jsonl_files_in_data_dir"] == 0
        return {"original_fake_order": original, "explicit_verify_probe": probe}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    print(json.dumps(run(args.binary), indent=2))
