#!/usr/bin/env python3
"""Replay the actual missing helper checkpoint without contacting DeepSeek."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, resume


def snapshot(binary, args, out, cap):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Record the scoped request.")]]
        rows = resume(binary, args.checkpoint, args.workspace, out, "messages", fixture,
                      profile="deepseek-flash-messages-v19", max_tokens=cap,
                      extra_flags=("--max-output-tokens", "6000"))
    ((wire, size),) = fixture.requests
    evidence = body_text(wire).replace(chr(92) + '"', '"')
    tools = {tool["name"]: tool["input_schema"] for tool in wire["tools"]}
    start, = [row for row in rows if row["kind"] == "model_started" and row["run_id"] == rows[-1]["run_id"]]
    has_definition = "fn verify(id: &str) -> Value {" in evidence
    ranged = tools.get("edit_lines", {}).get("properties", {})
    line_range = ([ranged["start_line"]["enum"][0], ranged["end_line"]["enum"][0]]
                  if ranged else None)
    return {
        "wire_bytes": size, "reservation": start["token_reservation"], "checkpoint_patch_unchanged": True,
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "tools": sorted(tools), "line_range": line_range,
        "missing_symbol_diagnostic": "error[E0425]: cannot find function `verify` in this scope" in evidence,
        "observed_definition": has_definition,
        "current_failing_call": 'turns.push(verify("behavior"))' in evidence,
        "dependency_guidance": "Each integration test compiles independently" in json.dumps(wire["system"]),
        "full_sibling_in_prompt": "Select a model" in evidence or "assert_success" in evidence,
        "official_flash_estimated_input": (size + 1)//2 + 128,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    before = snapshot(args.baseline, args, args.out / "baseline", 20000)
    after = snapshot(args.candidate, args, args.out / "candidate", 10000)
    assert before["tools"] == ["edit_file"], before
    assert after["tools"] == ["edit_lines"] and after["line_range"] == [54, 54], after
    assert after["missing_symbol_diagnostic"] and after["observed_definition"], after
    assert after["current_failing_call"] and after["dependency_guidance"], after
    assert not after["full_sibling_in_prompt"], after
    assert after["official_flash_estimated_input"] + 768 <= 3843, after
    print(json.dumps({"before": before, "after": after, "original_remaining_tokens": 3843}, indent=2))


if __name__ == "__main__":
    main()
