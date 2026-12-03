#!/usr/bin/env python3
"""Audit full and compact Flash requests using a frozen SSE response and local tokenizer."""

import argparse
from hashlib import sha256
import importlib.util
import json
from pathlib import Path
import sys

from tokenizers import Tokenizer

TASKS = Path(__file__).resolve().parents[2]
ENTRY = TASKS / "JG-0087-unchanged-edits/evidence/replay_flash_noop.py"
SPEC = importlib.util.spec_from_file_location("flash_noop", ENTRY)
fixture = importlib.util.module_from_spec(SPEC)
sys.dont_write_bytecode = True
SPEC.loader.exec_module(fixture)

TOKENIZER_SHA256 = "c90dfa01249db1be4245780a052ede752e1361c612ac6d08e2bdada7d599476b"
CANDIDATE_LOOPBACK_CAP = 11150


def summarize(raw, tokenizer, budget):
    request = json.loads(raw)
    payload = request["messages"][0]["content"][0]["text"]
    byte_count = len(raw)
    raw_tokens = len(tokenizer.encode(raw.decode(), add_special_tokens=False).ids)
    standard = (byte_count + 1) // 2 + 128
    compact = (5 * byte_count + 15) // 16 + 128
    return {
        "request_bytes": byte_count,
        "local_tokenizer_raw_tokens": raw_tokens,
        "standard_reservation_input": standard,
        "compact_reservation_input": compact,
        "minimum_output_tokens": 768,
        "native_remaining_tokens": budget,
        "fits_compact_reservation": compact + 768 <= budget,
        "project_instructions_bytes": len(payload.split("# AGENTS.md", 1)[1]
                                          .split("Finish the named", 1)[0].encode()) + len("# AGENTS.md"),
        "registered_command_footer_in_prompt": "Registered checks:\n- behavior:" in payload,
        "related_source_count": payload.count("Related source read since the failure"),
    }


def audit(binary, out, tokenizer, before):
    original = json.loads(fixture.OFFICIAL.read_text())
    case = fixture.seed_checkpoint(binary, out)
    target = case / "workspace" / original["edit"]["call"]["path"]
    original_bytes = target.read_bytes()
    cap = 10900 if before else CANDIDATE_LOOPBACK_CAP
    run, events, calls = fixture.mock_resume(binary, case, original, cap, before)
    assert len(calls) == 2 and run.returncode == 1, run.stdout + run.stderr
    start = next(e for e in events if e["kind"] == "tool_started" and e["intent"]["call"] == original["edit"]["call"])
    recorded = [e for e in events if e.get("run_id") == start["run_id"]]
    usage = next(e["usage"] for e in recorded if e["kind"] == "model_finished")
    if not before:
        assert usage == original["request"]["usage"]
    assert target.read_bytes() == original_bytes
    assert all(e["intent"]["call"]["tool"] != "verify" for e in recorded if e["kind"] == "tool_started")
    second = json.loads(calls[1])
    assert [tool["name"] for tool in second["tools"]] == ["edit_file"]
    text = second["messages"][0]["content"][0]["text"]
    check_ids = "behavior, compile, format, quality, regression"
    for required in ("&run.stdout", "ledger_run_ids_in_sequence", check_ids, "read version still applies",
                     "version_id 6", "within the isolated Git workspace", "real temporary SQLite ledger",
                     "Keep strict workspace lints", "# AGENTS.md", fixture.STEERING):
        assert required in text, required
    remaining = original["budget"] - sum(original["request"]["usage"].values())
    summary = summarize(calls[1], tokenizer, remaining)
    if before:
        assert summary["registered_command_footer_in_prompt"] and summary["related_source_count"] == 2
    else:
        assert not summary["registered_command_footer_in_prompt"] and summary["related_source_count"] == 0
        assert summary["fits_compact_reservation"]
    return {
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "loopback_audit_cap": cap,
        "first_reply_usage": usage,
        "initial_request": summarize(calls[0], tokenizer, original["budget"]),
        "retry_request": summary,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--tokenizer", required=True, type=Path)
    parser.add_argument("--before", action="store_true")
    args = parser.parse_args()
    assert sha256(args.tokenizer.read_bytes()).hexdigest() == TOKENIZER_SHA256
    tokenizer = Tokenizer.from_file(str(args.tokenizer))
    print(json.dumps(audit(args.binary.resolve(), args.out.resolve(), tokenizer, args.before), indent=2))
