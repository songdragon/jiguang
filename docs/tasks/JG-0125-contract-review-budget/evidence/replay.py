#!/usr/bin/env python3
"""Compare contract review projections of the frozen Flash checkpoint."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, resume


FILE = "crates/jiguang-core/src/tool_specs.rs"
PRESENT_SOURCE = "Search tracked and non-ignored files for a single literal."


def capture(binary, args, name, cap):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Record the contract review.")]]
        rows = resume(binary, args.checkpoint, args.workspace, args.out / name, "messages", fixture,
                      profile="deepseek-flash-messages-v19", max_tokens=cap,
                      extra_flags=("--max-output-tokens", "6000"))
    request, size = fixture.requests[0]
    body = body_text(request)
    run = rows[-1]["run_id"]
    events = [row for row in rows if row["run_id"] == run]
    start, = [event for event in events if event["kind"] == "model_started"]
    assert start["contract_review"]
    actions = [event["intent"]["call"] for event in events if event["kind"] == "tool_started"]
    return {
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "checkpoint_unchanged": True,
        "cap": cap,
        "bytes": size,
        "tools": [tool["name"] for tool in request["tools"]],
        "runtime_actions": actions,
        "source_visible": PRESENT_SOURCE in body,
        "versioned_source_visible": PRESENT_SOURCE in body and "version_id=" in body,
        "focus_visible": f"Unmodified named path {FILE}" in body or
                         ("unmodified_named_path" in body and FILE in body),
        "description_requirement_visible": "Update the search tool description to explain the preview" in body,
        "regression_requirement_visible": "verifying the durable tool output" in body,
        "local_reservation": start["token_reservation"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    before = capture(args.baseline, args, "before", 22000)
    after = capture(args.candidate, args, "after", 9800)
    assert not before["source_visible"] and not before["focus_visible"], before
    assert {"tool": "read_file", "path": FILE, "start_line": 1, "end_line": 80} in after["runtime_actions"], after
    assert all(after[name] for name in ("source_visible", "versioned_source_visible", "focus_visible",
                                        "description_requirement_visible", "regression_requirement_visible")), after
    assert "edit_file" in after["tools"], after
    # Official Flash estimates ceil(bytes / 2) + 128; loopback uses bytes + 128.
    prior_remaining = 5384
    estimated_input = (after["bytes"] + 1) // 2 + 128
    assert prior_remaining - estimated_input >= 1024, after
    print(json.dumps({
        "baseline": before, "budget_reduced_candidate": after,
        "official_flash_estimator_for_candidate_bytes": {
            "tokens_remaining_in_frozen_run": prior_remaining, "estimated_input": estimated_input,
            "available_output": prior_remaining - estimated_input, "minimum_output": 1024,
        },
    }, indent=2))


if __name__ == "__main__":
    main()
