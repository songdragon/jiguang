"""Audit public source and verifier references in byte-length-checked request reconstructions."""

import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "JG-0037-source-retention" / "evidence"))
from measure_visibility import analyze, parts


def measure(trial, scratch):
    events = [json.loads(line) for line in (trial / "events.jsonl").read_text().splitlines()]
    fake_runs = {event["run_id"] for event in events if event["kind"] == "run_started"
                 and event["run"]["model"]["provider"] == "fake"}
    filtered = scratch / trial.name
    filtered.mkdir()
    (filtered / "events.jsonl").write_text("".join(
        json.dumps(event) + "\n" for event in events if event["run_id"] not in fake_runs
    ))
    requests = trial / "prewrite-requests"
    result = analyze(filtered, requests, require_original_length=True)
    mentions = []
    for path in sorted(requests.glob("*.json")):
        body = json.loads(path.read_text())
        mentions.append(sum(text.count("public_status.py") for _, text in parts(body)))
    result["requests_with_checker_path"] = sum(n > 0 for n in mentions)
    result["checker_path_occurrences"] = sum(mentions)
    return result


if __name__ == "__main__":
    lab = Path(sys.argv[1])
    with tempfile.TemporaryDirectory(prefix="jiguang-visible-prewrite-") as scratch:
        rows = [measure(path.parent, Path(scratch)) for path in sorted(lab.glob("*/prewrite-requests"))]
    print(json.dumps(rows, indent=2))
