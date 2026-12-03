#!/usr/bin/env python3
"""Replay exact visible reads and a metered Messages output limit on JG-0135 checkpoints."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from unittest.mock import patch

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0135-scoped-paths-and-bindings/evidence"))
import repair_replay
import recover

TARGET = "docs/code-design.md"


def gpt_replay(binary, work, reference, out, replay):
    propose = repair_replay.gpt_calls

    def with_visible_read(request, workspace, reference):
        return [
            repair_replay.call("read_file", "already-visible", path=TARGET,
                               start_line=1, end_line=3),
            *propose(request, workspace, reference),
        ]

    with patch.object(repair_replay, "gpt_calls", with_visible_read):
        result = replay(binary, work, reference, out, "events")
    events = read_events(binary, work, out)
    reads = [entry["intent"]["call"] for entry in events if entry["kind"] == "tool_started"
             and entry["intent"]["call"]["tool"] == "read_file"]
    assert not any(call["path"] == TARGET and call["start_line"] == 1
                   and call["end_line"] == 3 for call in reads), reads
    wide_reads = [call for call in reads if call["path"] == TARGET and call["end_line"] >= 50]
    assert len(wide_reads) == 2, reads
    result["visible_read_skipped"] = True
    result["wide_read_allowed"] = True
    return result


def read_events(binary, work, out):
    output = subprocess.check_output(
        [binary, "--workspace", work, "--data-dir", out / "state", "status", "--events"],
        cwd=work,
    )
    events = [json.loads(line) for line in output.splitlines()]
    run_id = events[-1]["run_id"]
    return [entry for entry in events if entry["run_id"] == run_id]


def flash_replay(binary, work, reference, out):
    original_events = recover.messages_events
    with recover.ProtocolFixture() as server:
        server.outputs = [[repair_replay.call("request_input", "stop", message="Archive checkpoint.")]]

        def propose_edit():
            edit = repair_replay.flash_calls(server.requests[0][0], work, reference)
            server.outputs[:0] = [edit, edit]

        server.on_first = propose_edit

        def metered_events(blocks, stop_message):
            first = len(server.requests) == 1
            for event in original_events(blocks, stop_message):
                if event["type"] == "message_start":
                    event["message"]["usage"] = {"input_tokens": 2121}
                if event["type"] == "message_delta":
                    if first:
                        event["delta"]["stop_reason"] = "max_tokens"
                    event["usage"] = {"output_tokens": 3500 if first else 490}
                yield event

        env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
        env["JG_LIMIT_REPLAY_KEY"] = "loopback"
        command = [
            binary, "--workspace", work, "--data-dir", out / "state", "resume",
            "--provider", "deepseek", "--protocol", "messages", "--model", "deepseek-flash",
            "--profile", "deepseek-flash-messages-v19", "--thinking", "enabled",
            "--api-key-env", "JG_LIMIT_REPLAY_KEY", "--endpoint", server.endpoint("messages"),
            "--max-runs", "1", "--max-tokens", "28000", "--max-output-tokens", "3500",
            "--max-input-bytes", "32000", "--request-timeout", "25",
        ]
        with patch.object(recover, "messages_events", metered_events), (out / "run.log").open("x") as log:
            status = subprocess.run(command, cwd=work, env=env, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=100)
    assert status.returncode == 1 and not server.outputs, (out / "run.log").read_text()
    first, retry, _ = [request for request, _ in server.requests]
    modes = [first["thinking"]["type"], retry["thinking"]["type"]]
    assert modes == ["enabled", "disabled"], modes
    assert first["tools"] == retry["tools"]
    first_prompt = repair_replay.body_text(first)
    retry_prompt = repair_replay.body_text(retry)
    assert "Submit the edit tool call directly." in retry_prompt
    for term in ("version_id", "preview_search_match", "SEARCH_PREVIEW_MAX_BYTES", "E0425"):
        assert term in first_prompt and term in retry_prompt

    events = read_events(binary, work, out)
    finishes = [entry for entry in events if entry["kind"] == "model_finished"]
    assert finishes[0]["error"]["kind"] == "output_limit"
    assert finishes[0]["usage"] == {"input_tokens": 2121, "output_tokens": 3500}
    assert finishes[1]["error"] is None
    writes = [entry for entry in events if entry["kind"] == "tool_started"
              and entry["intent"]["call"]["tool"] == "edit_file"]
    assert len(writes) == 1 and writes[0]["seq"] > finishes[1]["seq"], writes
    proofs = [entry for entry in events if entry["kind"] == "tool_finished"
              and entry["result"].get("verification_evidence")]
    checks = [entry["result"]["verification_evidence"] for entry in proofs]
    assert [check["criterion_id"] for check in checks] == ["compile", "behavior"], checks
    assert all(check["exit_code"] == 0 for check in checks) and proofs[0]["seq"] > writes[0]["seq"]
    return {
        "request_bytes": [length for _, length in server.requests],
        "thinking": modes,
        "first_metering": finishes[0]["usage"],
        "same_diagnostic_and_edit_tool": True,
        "truncated_candidate_written": False,
        "writes": len(writes),
        "checks": [check["criterion_id"] for check in checks],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "checkpoints", "matrix", "reference", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    existing = repair_replay.replay

    def replay(binary, work, reference, out, subject):
        if subject == "events":
            return gpt_replay(binary, work, reference, out, existing)
        return flash_replay(binary, work, reference, out)

    with args.binary.open("rb") as binary:
        report = {"binary_sha256": hashlib.file_digest(binary, "sha256").hexdigest()}
    with patch.object(repair_replay, "replay", replay):
        for subject, case in (("events", "openai-events"), ("search", "deepseek-search")):
            report[case] = repair_replay.run(
                args.binary, args.checkpoints / case, args.matrix / case / "workspace",
                args.reference / f"reference-{subject}" / "workspace", args.out / case, subject,
            )
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
