#!/usr/bin/env python3
"""Replay the frozen no-op with a local Messages endpoint and print the ledger receipt."""

import argparse
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from threading import Thread

TASKS = Path(__file__).resolve().parents[2]
CHECKPOINT = TASKS / "JG-0079-regression-closeout/evidence/checkpoint.py"
OFFICIAL = TASKS / "JG-0086-format-in-run/evidence/flash-official-result.json"
STEERING = (
    "Finish the named CLI integration regression and final registered checks. "
    "Production paging is present. Use the persisted event ledger to check the generated runs "
    "and their order. Preserve the required behavior and strict engineering checks. "
    "The verification scripts may be external; invoke verify by criterion ID."
)


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.requests.append(raw)
        if len(self.server.requests) != 1:
            self.send_error(400, "Offline capture ends after the retry")
            return
        call = self.server.original_edit.copy()
        message = {
            "type": "tool_use", "id": "frozen-noop", "name": call.pop("tool"), "input": call,
        }
        usage = self.server.usage
        events = [
            {"type": "message_start", "message": {"role": "assistant", "content": [],
                                                 "usage": {"input_tokens": usage["input_tokens"]}}},
            {"type": "content_block_start", "index": 0, "content_block": message},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": {"stop_reason": "tool_use"},
             "usage": {"output_tokens": usage["output_tokens"]}},
            {"type": "message_stop"},
        ]
        body = "".join(f"data: {json.dumps(event)}\n\n" for event in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def mock_resume(binary, case, original, audit_cap, probe_retry):
    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        server.requests = []
        server.original_edit = original["edit"]["call"]
        server.usage = {"input_tokens": 2, "output_tokens": 1} if probe_retry else original["request"]["usage"]
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            prefix = [binary, "--workspace", case / "workspace", "--data-dir", case / "state"]
            env = {**os.environ, "JIGUANG_LOCAL_KEY": "fixture-only"}
            rustfmt = ["rustfmt", "--edition", "2024", "--config", "skip_children=true",
                       server.original_edit["path"]]
            argv = [
                "--provider", "deepseek", "--model", "deepseek-flash", "--protocol", "messages",
                "--thinking", "disabled", "--profile", "deepseek-flash-messages-v8", "--endpoint",
                f"http://127.0.0.1:{server.server_port}/messages", "--api-key-env", "JIGUANG_LOCAL_KEY",
                "--max-tokens", str(audit_cap), "--max-tools", "16", "--max-output-tokens", "6000",
                "--max-steps", "2", "--format-on-closeout", "format",
                "--allow-command", json.dumps(rustfmt), "--input", STEERING,
            ]
            run = subprocess.run([*prefix, "resume", *argv], cwd=case / "workspace",
                                 capture_output=True, text=True, env=env, timeout=45)
            events = subprocess.check_output([*prefix, "status", "--events"], text=True, timeout=20)
        finally:
            server.shutdown()
            thread.join()
        return run, list(map(json.loads, events.splitlines())), list(server.requests)


def seed_checkpoint(binary, out):
    subprocess.run(
        [sys.executable, "-I", CHECKPOINT, "--binary", binary, "--out", out, "--provider",
         "deepseek", "--seed-only", "--flash-streams", "--focused-closeout", "--fixture-reference",
         "--format-closeout"],
        check=True, stdout=subprocess.DEVNULL, timeout=240,
    )
    return out / "deepseek"


def replay(binary: Path, out: Path, audit_cap: int, probe_retry: bool) -> dict:
    original = json.loads(OFFICIAL.read_text())
    case = seed_checkpoint(binary, out)
    target = case / "workspace" / original["edit"]["call"]["path"]
    original_bytes = target.read_bytes()
    run, events, requests = mock_resume(binary, case, original, audit_cap, probe_retry)
    assert run.returncode == 1 and len(requests) == 1 + probe_retry, run.stdout + run.stderr
    edit_start = next(e for e in events if e["kind"] == "tool_started"
                      and e["intent"]["call"] == original["edit"]["call"])
    run_id = edit_start["run_id"]
    readback = [e for e in events if e.get("run_id") == run_id]
    edit_result = next(e["result"] for e in readback if e["kind"] == "tool_finished"
                       and e["execution_id"] == edit_start["intent"]["execution_id"])
    assert edit_start["intent"]["effect"] == "read_only"
    assert edit_result["status"] == "error" and "No changes applied" in edit_result["output"], edit_result
    assert target.read_bytes() == original_bytes
    assert not any(e["kind"] == "tool_started" and e["intent"]["call"]["tool"] == "verify"
                   for e in readback)
    usage = next(e for e in readback if e["kind"] == "model_finished")["usage"]
    assert usage == ({"input_tokens": 2, "output_tokens": 1} if probe_retry else original["request"]["usage"])
    first = json.loads(requests[0])
    first_contents = json.dumps(first["messages"], ensure_ascii=False)
    assert "previous edit changed no bytes" not in first_contents
    assert [tool["name"] for tool in first["tools"]] == ["edit_file"]
    report = next(e["report"] for e in readback if e["kind"] == "run_settled")
    result = {
        "run_id": run_id, "edit_start_seq": edit_start["seq"], "edit_status": edit_result["status"],
        "effect": edit_start["intent"]["effect"], "fixture_file_unchanged": True,
        "registered_verification_tools": 0, "replayed_usage": usage,
        "loopback_audit_cap": audit_cap, "first_request_bytes": len(requests[0]),
        "outcome": report["outcome"],
    }
    if not probe_retry:
        assert report["outcome"] == "budget_exhausted"
        return {**result, "budget_decision": report["message"]}
    retry = json.loads(requests[1])
    retry_contents = json.dumps(retry["messages"], ensure_ascii=False)
    assert "The previous edit changed no bytes" in retry_contents
    assert re.search(r"version_id[ =]+%d\b" % original["edit"]["call"]["version_id"], retry_contents)
    for marker in ("&run.stdout", "ledger_run_ids_in_sequence", "regression", "strict"):
        assert marker in retry_contents, marker
    assert [tool["name"] for tool in retry["tools"]] == ["edit_file"]
    remaining = original["budget"] - sum(original["request"]["usage"].values())
    native_input_estimate = (len(requests[1]) + 1) // 2 + 128
    minimum_output = 768
    return {
        **result,
        "corrective_request_bytes": len(requests[1]), "corrective_request_has_failure_and_source": True,
        "native_remaining_tokens": remaining, "native_estimate_for_corrective_request": native_input_estimate,
        "minimum_output": minimum_output, "native_estimate_fits": native_input_estimate + minimum_output <= remaining,
        "terminal_mock_response": "Intentional HTTP 400 after capture",
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--loopback-cap", default=10900, type=int)
    parser.add_argument("--probe-retry", action="store_true",
                        help="Use a synthetic 3-token receipt to capture the next request locally.")
    args = parser.parse_args()
    print(json.dumps(replay(args.binary.resolve(), args.out.resolve(), args.loopback_cap, args.probe_retry), indent=2))
