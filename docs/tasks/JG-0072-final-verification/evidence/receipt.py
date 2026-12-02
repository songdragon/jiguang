#!/usr/bin/env python3
"""Check the preserved Run prefix and derive a compact terminal replay receipt."""

import argparse
import hashlib
import json
from pathlib import Path
import sqlite3
import sys

GRADE_DIR = (
    Path(__file__).resolve().parents[2]
    / "JG-0070-cross-crate-early-build" / "evidence"
)
sys.path.insert(0, str(GRADE_DIR))
import grade


def read_json(path):
    return json.loads(path.read_text())


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def database_events(state):
    (database,) = state.glob("*/tasks.sqlite3")
    # The CLI has exited and checkpointed the database. Opening it immutable
    # keeps SQLite from creating WAL side files alongside the evidence.
    assert not database.with_name(database.name + "-wal").exists()
    with sqlite3.connect(database.resolve().as_uri() + "?immutable=1", uri=True) as connection:
        return [json.loads(value) for (value,) in connection.execute(
            "SELECT envelope FROM events ORDER BY seq"
        )]


def run_prefix(events, original):
    without_time = lambda event: {key: value for key, value in event.items() if key != "at_ms"}
    assert len(events) > len(original)
    assert [without_time(event) for event in events[:len(original)]] == [
        without_time(event) for event in original
    ]
    return events[len(original):]


def summarize(report):
    return {key: report[key] for key in (
        "outcome", "steps", "tools", "known_tokens", "estimated_tokens",
        "unmeasured_requests", "token_budget_overrun", "missing_checks", "message",
    )}


def receipt(archive, control_state, candidate_state):
    original = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
    original_settlement = original.pop()
    original_report = original_settlement["report"]
    assert original_settlement["kind"] == "run_settled"
    (start,) = [event for event in original if event["kind"] == "run_started"]
    run = start["run"]
    control = run_prefix(database_events(control_state), original)
    selected = run_prefix(database_events(candidate_state), original)
    assert [event["kind"] for event in control] == ["run_settled"]
    assert all(event["run_id"] == run["id"] for event in control + selected)
    assert control[0]["report"] == original_report
    assert [event["kind"] for event in selected] == [
        "tool_batch_accepted", "tool_started", "tool_finished", "model_started",
        "model_finished", "completion_evaluated", "run_settled",
    ]
    accepted, started, finished, request, response, evaluation, settlement = selected
    report = settlement["report"]
    (verify,) = accepted["calls"]
    assert verify["call"] == {"tool": "verify", "criterion_id": "quality"}
    assert "replay" not in verify and "replay" not in started["intent"]
    assert started["intent"]["execution_id"] == verify["execution_id"] == finished["execution_id"]
    assert finished["result"]["status"] == "ok"
    proof = finished["result"]["verification_evidence"]
    assert proof["exit_code"] == 0 and proof["criterion_id"] == "quality"
    snapshot = report["workspace_snapshot"]
    assert proof["before"] == proof["after"] == evaluation["snapshot"] == snapshot
    assert snapshot == original_report["workspace_snapshot"]
    assert report["workspace_diff"] == original_report["workspace_diff"]
    assert original_report["missing_checks"] == [{"criterion_id": "quality", "reason": "not_run"}]
    assert request["completion_only"] and response["error"] is None
    assert report["outcome"] == "completed" and report["missing_checks"] == []
    assert [item["criterion_id"] for item in report["verified_checks"]] == [
        "behavior", "compile", "format", "quality",
    ]
    assert original_report["steps"] + 1 == request["attempt"] == report["steps"]
    assert report["tools"] == original_report["tools"] + 1
    usage = response["usage"]
    incremental = report["known_tokens"] - original_report["known_tokens"]
    assert incremental == usage["input_tokens"] + usage["output_tokens"]
    assert report["known_tokens"] <= run["budget"]["tokens"] and report["token_budget_overrun"] == 0

    paths, patch = grade.migration.paths_and_patch(archive / "workspace")
    frozen = archive / "candidate.diff"
    assert patch.encode() == frozen.read_bytes()
    independent = read_json(archive / "grade.json")
    assert independent["paths"] == paths and independent["pass"]
    return {
        "task_id": start["task_id"],
        "run": {key: run[key] for key in ("id", "model", "profile", "budget")},
        "prefix_events": len(original),
        "original_elapsed_ms": original_settlement["at_ms"] - start["at_ms"],
        "input_sha256": {name: digest(archive / name) for name in (
            "events.jsonl", "criteria.json", "candidate.diff",
        )},
        "snapshot": snapshot,
        "control": summarize(original_report),
        "candidate": summarize(report),
        "candidate_events": [{"seq": event["seq"], "kind": event["kind"]} for event in selected],
        "check": {"seq": finished["seq"], "evidence": proof, "artifacts": finished["result"]["artifacts"]},
        "model_receipt": {
            "completion_only": request["completion_only"],
            "input_bytes": request["input_bytes"],
            "token_reservation": request["token_reservation"],
            "usage": usage,
            "incremental_tokens": incremental,
        },
        "independent_grade": independent,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("control_state", type=Path)
    parser.add_argument("candidate_state", type=Path)
    args = parser.parse_args()
    print(json.dumps(receipt(args.archive, args.control_state, args.candidate_state), indent=2))
