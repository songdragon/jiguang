#!/usr/bin/env python3
"""Compare the request after a real nested Fake fixture verification failure."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, resume


def capture(binary, args, label, max_tokens, *, blocked=False):
    with ProtocolFixture() as server:
        if not blocked:
            server.outputs = [[call("request_input", "stop", message="Record the repair request.")]]
        events = resume(binary, args.checkpoint, args.workspace, args.out / label, "messages",
                        server, profile="deepseek-flash-messages-v19", max_tokens=max_tokens,
                        extra_flags=("--max-output-tokens", "6000"))
    if blocked:
        assert not server.requests, server.requests
        report = events[-1]["report"]
        assert report["outcome"] == "budget_exhausted", report
        return {"outcome": report["outcome"], "message": report["message"]}
    [(request, size)] = server.requests
    run_id = events[-1]["run_id"]
    records = [row for row in events if row["run_id"] == run_id]
    [model] = [row for row in records if row["kind"] == "model_started"]
    evidence = body_text(request)
    matches = [
        ("failed_command_visible", 'Command ["cmp", "app.py",'),
        ("test_inputs_visible", 'fixture.workspace.join("long.txt")'),
        ("nested_tool_result_visible", '["result"]'),
        ("current_source_version_visible", "at version_id="),
        ("events_entry_point_visible", '["status", "--events"]'),
    ]
    return {
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "wire_bytes": size,
        "user_text_bytes": len(evidence.encode()),
        "token_reservation": model["token_reservation"],
        "native_tool_result_blocks": sum(
            block["type"] == "tool_result"
            for message in request["messages"] for block in message["content"]
        ),
        "tools": [spec["name"] for spec in request["tools"]],
        "runtime_calls": [row["intent"]["call"] for row in records
                          if row["kind"] == "tool_started"],
        "evidence": {name: text in evidence for name, text in matches},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    blocked = capture(args.baseline, args, "baseline-limited", 10500, blocked=True)
    baseline = capture(args.baseline, args, "baseline-wide", 19000)
    candidate = capture(args.candidate, args, "candidate-limited", 10500)
    assert candidate["tools"] == ["edit_line_ranges"], candidate
    assert all(candidate["evidence"].values()), candidate
    assert candidate["wire_bytes"] < baseline["wire_bytes"], (baseline, candidate)
    assert candidate["token_reservation"]["output_tokens"] >= 768
    print(json.dumps({"baseline_limited": blocked, "baseline_wide": baseline,
                      "candidate_limited": candidate}, indent=2))


if __name__ == "__main__":
    main()
