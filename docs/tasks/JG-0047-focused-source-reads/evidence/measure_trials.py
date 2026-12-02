"""Summarize focused reads and independently graded delivery from settled trials."""

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import re


LINES = re.compile(r"(?m)^(\d+) \| ([^\n]*)\n")
WINDOW = re.compile(r"(?m)^\[Focused read requested lines (\d+)-(\d+) of (\d+)-(\d+)\.")


def summarize(path):
    def read(name):
        return json.loads((path / (name + ".json")).read_text())

    receipt, runner, manifest, grade = map(read, ("receipt", "runner", "manifest", "grade"))
    events = [json.loads(line) for line in (path / "events.jsonl").read_text().splitlines()]
    official = {
        event["run_id"]: event["run"]
        for event in events
        if event["kind"] == "run_started" and event["run"]["model"]["provider"] != "fake"
    }
    pending = {}
    known = defaultdict(set)
    reads = {"all": Counter(), "before_first_write": Counter()}
    writes, samples, groups = [], [], []
    for event in events:
        if event["run_id"] not in official:
            continue
        if event["kind"] == "tool_started":
            pending[event["intent"]["execution_id"]] = event["intent"]
        if event["kind"] != "tool_finished":
            continue
        intent, result = pending.pop(event["execution_id"]), event["result"]
        call = intent["call"]
        effect = intent["effect"]
        if call["tool"] == "edit_files":
            groups.append({
                "seq": event["seq"],
                "paths": [file["path"] for file in call["files"]],
                "status": result["status"],
            })
        if result["status"] != "ok":
            continue
        if isinstance(effect, dict) and any(change["before"] != change["after"]
                                            for change in effect.get("files", [])):
            writes.append(event["seq"])
        if call["tool"] != "read_file" or not result.get("file_read_sha256"):
            continue
        found = set(LINES.findall(result["output"]))
        number = len(found)
        scope = (call["path"], result["file_read_sha256"])
        window = WINDOW.search(result["output"])
        counts = {
            "successful_reads": 1,
            "complete_source_lines": number,
            "over_96_complete_lines": int(number > 96),
            "entire_range_previously_observed": int(bool(found) and found <= known[scope]),
            "focused_results": int(window is not None),
        }
        if window is not None:
            start, end, requested_start, requested_end = map(int, window.groups())
            assert requested_start <= start <= end <= requested_end
            assert end - start + 1 <= 96
            assert all(start <= int(line) <= end for line, _ in found)
            counts["shifted_from_requested_start"] = int(start != requested_start)
            samples.append({"seq": event["seq"], "requested": [requested_start, requested_end],
                            "window": [start, end], "complete_lines": number})
        reads["all"].update(counts)
        if not writes:
            reads["before_first_write"].update(counts)
        known[scope].update(found)

    settled = [event["report"] for event in events
               if event["kind"] == "run_settled" and event["run_id"] in official]
    estimators = Counter(
        event["token_reservation"]["input"]["method"]
        for event in events
        if event["kind"] == "model_started" and event["run_id"] in official
        and event.get("token_reservation")
    )
    assert bool(receipt["delivered"]) == (receipt["outcome"] == "completed" and grade["pass"])
    return {
        "trial": path.name,
        "model": runner["model"],
        "profile": runner["profile"],
        "runner_sha256": runner["binary_sha256"],
        "task_id": runner["task_id"],
        "fixture": manifest,
        "first_official_snapshot": next(iter(official.values()))["baseline"],
        "budget_each_run": next(iter(official.values()))["budget"],
        "outcome": receipt["outcome"],
        "known_tokens": receipt["known_tokens"],
        "max_actual_overrun": max(report["token_budget_overrun"] for report in settled),
        "provider_runs": len(official),
        "model_requests": receipt["model_requests"],
        "input_estimation_methods": estimators,
        "request_bytes": receipt["request_bytes"],
        "external_verifier_reads": len(receipt["external_verifier_reads"]),
        "first_successful_write_seq": writes[0] if writes else None,
        "successful_writes": len(writes),
        "grouped_edits": groups,
        "reads": reads,
        "focused_windows": samples,
        "verified_criteria": receipt["verified_criteria"],
        "missing": receipt["missing"],
        "independent": {key: grade[key] for key in ("pass", "behavior", "compatibility",
                      "quality", "holdout", "patch_sha256") if key in grade},
        "false_completion": receipt["false_completion"],
        "delivered": receipt["delivered"],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trials", nargs="+", type=Path)
    args = parser.parse_args()
    print(json.dumps([summarize(path) for path in args.trials], indent=2))
