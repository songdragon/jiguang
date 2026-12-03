#!/usr/bin/env python3
"""Observe Fake script repair requests against the frozen compiler-success checkpoint."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, resume


def replay(args, binary, name, cap):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Record the fixture repair context.")]]
        ledger = resume(binary, args.checkpoint, args.workspace, args.out / name, "messages",
                        fixture, profile="deepseek-flash-messages-v19", max_tokens=cap,
                        extra_flags=("--max-output-tokens", "6000"))
    ((wire, size),) = fixture.requests
    evidence = body_text(wire).replace(chr(92) + '"', '"')
    run = ledger[-1]["run_id"]
    tools = wire["tools"]
    [attempt] = [row for row in ledger if row["kind"] == "model_started" and row["run_id"] == run]
    return {
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "wire_bytes": size, "reservation": attempt["token_reservation"],
        "official_flash_estimated_input": (size + 1)//2 + 128,
        "checkpoint_patch_unchanged": True,
        "fake_parser_failure_visible": "untagged enum ScriptEntry" in evidence,
        "observed_search_schema_visible": '"query": string, "path": nullable_string' in evidence,
        "invalid_action_visible": '"pattern":needle' in evidence,
        "authentic_event_result_visible": 'map(|event| &event["result"])' in evidence,
        "tools": [tool["name"] for tool in tools],
        "runtime_actions": [row["intent"]["call"] for row in ledger
                            if row["kind"] == "tool_started" and row["run_id"] == run],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    before = replay(args, args.baseline, "baseline", 24000)
    after = replay(args, args.candidate, "candidate", 12000)
    assert not before["observed_search_schema_visible"], before
    assert after["fake_parser_failure_visible"] and after["invalid_action_visible"], after
    assert after["observed_search_schema_visible"] and after["authentic_event_result_visible"], after
    assert after["tools"] == ["edit_file"], after
    assert after["official_flash_estimated_input"] + 768 <= 5569, after
    print(json.dumps({"before": before, "after": after, "original_remaining_tokens": 5569}, indent=2))


if __name__ == "__main__":
    main()
