#!/usr/bin/env python3
"""Measure whether the recorded GPT behavior failure survives resuming after inspection."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0120-gpt-quality-preflight/evidence"))
from replay_preflight import ProtocolFixture, call, prepare_checkpoint, resume


def capture(binary, case, checkpoint, out):
    with ProtocolFixture() as server:
        server.outputs = [[call("request_input", "stop", message="Record the resumed request.")]]
        events = resume(binary, checkpoint, case / "workspace", out, "responses", server,
                        profile="openai-responses-v9", max_tokens=30000)
    [(request, size)] = server.requests
    body = json.dumps(request, ensure_ascii=False)
    run_id = events[-1]["run_id"]
    calls = [entry["intent"]["call"] for entry in events
             if entry["kind"] == "tool_started" and entry["run_id"] == run_id]
    return {
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "wire_bytes": size,
        "current_cli_error": "unexpected argument '--run-id'" in body,
        "current_failure_marked_untrusted": "current_untrusted_log_tail" in body,
        "named_cli_entry_visible": "crates/jiguang-cli/src/main.rs" in body,
        "runtime_calls": calls,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "case", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    checkpoint = prepare_checkpoint(args.case, args.out)
    before = capture(args.baseline, args.case, checkpoint, args.out / "baseline")
    after = capture(args.candidate, args.case, checkpoint, args.out / "candidate")
    assert not before["current_cli_error"], before
    assert after["current_cli_error"] and after["current_failure_marked_untrusted"], after
    assert after["named_cli_entry_visible"] and not after["runtime_calls"], after
    assert after["wire_bytes"] < before["wire_bytes"], (before, after)
    print(json.dumps({"baseline": before, "candidate": after}, indent=2))


if __name__ == "__main__":
    main()
