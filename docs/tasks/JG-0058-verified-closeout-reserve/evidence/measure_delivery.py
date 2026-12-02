"""Summarize official model usage before the first actual source change."""

import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
from closeout_reserve import first_confirmed_write, read_events


def measure(trial):
    receipt = json.loads((trial / "receipt.json").read_text())
    manifest = json.loads((trial / "manifest.json").read_text())
    runner = json.loads((trial / "runner.json").read_text())
    events = read_events(trial / "events.jsonl")
    official = {row["run_id"]: row["run"] for row in events if row["kind"] == "run_started"
                and row["run"]["model"]["provider"] != "fake"}
    writing = first_confirmed_write(events)
    cutoff = writing if writing is not None else float("inf")
    requests = [row for row in events if row.get("run_id") in official
                and row["kind"] == "model_finished" and row["seq"] < cutoff]
    usage = sum(sum((row["usage"] or {}).get(metric, 0) for metric in ("input_tokens", "output_tokens"))
                for row in requests)
    writes = {
        row["intent"]["execution_id"]: [change["path"] for change in row["intent"]["effect"]["files"]
                                         if change["before"] != change["after"]]
        for row in events if row["kind"] == "tool_started"
        and isinstance(row["intent"]["effect"], dict) and "files" in row["intent"]["effect"]
    }
    finished = [row for row in events if row["kind"] == "tool_finished"
                and writes.get(row["execution_id"]) and row["result"]["status"] == "ok"]
    initial_request = next(row for row in events
                           if row["kind"] == "model_started" and row["run_id"] in official)
    patched = sorted({path for row in finished for path in writes[row["execution_id"]]})
    return {
        "trial": trial.name, "provider": runner["provider"], "profile": runner["profile"],
        "model": runner["model"], "runner_sha256": runner["binary_sha256"], "manifest": manifest,
        "outcome": receipt["outcome"], "delivered": receipt["delivered"],
        "known_tokens": receipt["known_tokens"], "model_requests": receipt["model_requests"],
        "configured_tokens_in_started_model_runs": sum(run["budget"]["tokens"] for run in official.values()),
        "model_budget_overrun": max((row["report"]["token_budget_overrun"]
            for row in events if row["kind"] == "run_settled" and row["run_id"] in official), default=0),
        "first_request_bytes": initial_request["input_bytes"], "first_write_seq": writing,
        "model_requests_before_first_write": len(requests) if writing is not None else None,
        "known_tokens_before_first_write": usage if writing is not None else None,
        "confirmed_writes": len(finished), "confirmed_write_paths": patched,
        "criteria_before_first_write": receipt["checks_before_write"],
        "verified_criteria": receipt["verified_criteria"], "missing": receipt["missing"],
        "independent": {key: value for key, value in receipt["grade"].items() if key != "error"},
        "initial_source_ranges": receipt.get("initial_source_ranges", []),
        "closeout_reserve": receipt.get("closeout_reserve"),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trials", type=Path, nargs="+")
    args = parser.parse_args()
    print(json.dumps([measure(p) for p in args.trials], indent=2))
