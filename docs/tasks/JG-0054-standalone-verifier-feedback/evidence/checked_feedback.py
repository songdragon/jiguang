"""Summarize feedback from requests reconstructed at known workspace snapshots."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


def eligible_requests(events):
    official = known_snapshot = recoverable_feedback = False
    for event in events:
        kind = event["kind"]
        if kind == "run_started":
            official = event["run"]["model"]["provider"] != "fake"
            known_snapshot = recoverable_feedback = official
        if not official:
            continue
        if kind == "tool_started" and event["intent"]["effect"] != "read_only":
            known_snapshot = False
        elif kind == "tool_finished":
            proof = event["result"].get("verification_evidence")
            if proof:
                known_snapshot = proof["after"] is not None
        elif kind == "completion_evaluated" or (kind == "model_finished" and event.get("error")):
            recoverable_feedback = False
        elif kind == "model_started" and known_snapshot and recoverable_feedback:
            yield event["seq"], event["input_bytes"]


def summarize(binary, trial):
    path = trial / "events.jsonl"
    events = [json.loads(line) for line in path.read_text().splitlines()]
    status = json.loads((trial / "runner.json").read_text())
    state = trial / "state"
    replay = state
    if status["provider"] == "deepseek":
        replay, = state.glob("*/*/private-model-replay")
    local = {name: os.environ[name] for name in ("PATH", "SYSTEMROOT") if name in os.environ}
    matched, unmatched = [], []
    with tempfile.TemporaryDirectory(prefix="jiguang-checked-replay-") as output:
        for seq, expected in eligible_requests(events):
            process = subprocess.run(
                [binary, path, replay, output, trial / "workspace" / "AGENTS.md"],
                env={**local, "JIGUANG_TRACE_CHECKED_REQUEST_SEQ": str(seq)},
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10,
            )
            if process.returncode:
                unmatched.append(seq)
                continue
            target = Path(output) / f"{seq}.json"
            raw = target.read_bytes()
            assert len(raw) == expected
            matched.append({"seq": seq, "bytes": expected,
                            "edit_checkpoint": b"Edit checkpoint." in raw,
                            "repeated_failure": b"repeated_failure" in raw,
                            "compacted_verifier": b"Earlier failed attempt at the current snapshot" in raw})
            target.unlink()
    return {"trial": trial.name, "matched": len(matched), "unmatched": unmatched,
            "feedback": [row for row in matched if any(row[key] for key in (
                "edit_checkpoint", "repeated_failure", "compacted_verifier"))]}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("trial", type=Path)
    args = parser.parse_args()
    print(json.dumps(summarize(args.binary, args.trial), indent=2))
