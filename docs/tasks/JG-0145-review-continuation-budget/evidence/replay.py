#!/usr/bin/env python3
"""Replay the recorded review reads over Responses with controlled local budget debits."""

import argparse
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
from threading import Thread


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.requests.append((len(raw), json.loads(raw)))
        output, usage = self.server.replies.pop(0)
        payload = json.dumps({"type": "response.completed", "response": {
            "status": "completed", "output": output, "usage": usage}})
        body = f"data: {payload}\n\n".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def trial(binary, args, label, calls, allowance, decision=None):
    destination = args.out / label
    destination.mkdir()
    state = destination / "state"
    shutil.copytree(args.checkpoint / "state", state)
    cap = 18000
    synthetic_usage = {"input_tokens": cap - allowance - 168, "output_tokens": 168}
    text = (json.dumps({"outcome": decision, "message": "The fixture needs more source."})
            if decision else "Fixture review complete.")
    answer = {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}
    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        server.requests = []
        server.replies = [(calls, synthetic_usage), ([answer], {"input_tokens": 2000, "output_tokens": 16})]
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
            env["JG145_REPLAY_KEY"] = "loopback"
            cli = [binary, "--workspace", args.workspace, "--data-dir", state]
            command = [*cli, "resume", "--provider", "openai", "--model", "gpt-6.2-sol",
                       "--profile", "openai-responses-v9", "--endpoint", f"http://127.0.0.1:{server.server_port}/responses",
                       "--api-key-env", "JG145_REPLAY_KEY", "--review-before-completion",
                       "--max-steps", "2", "--max-runs", "1", "--max-tools", "30", "--max-tokens", str(cap),
                       "--max-output-tokens", "1400", "--max-input-bytes", "32000", "--request-timeout", "10"]
            with (destination / "run.log").open("w") as log:
                subprocess.run(command, cwd=args.workspace, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=80)
            status = json.loads(subprocess.check_output([*cli, "status", "--json"], env=env, cwd=args.workspace))
            all_events = [json.loads(line) for line in subprocess.check_output(
                [*cli, "status", "--events"], env=env, cwd=args.workspace).splitlines()]
            events = [row for row in all_events if row["run_id"] == status["run"]["id"]]
        finally:
            server.shutdown()
            thread.join()
    requests = []
    starts = [event for event in events if event["kind"] == "model_started"]
    for (size, request), started in zip(server.requests, starts, strict=True):
        body = json.dumps(request, ensure_ascii=False)
        reproductions = []
        changed_paths = []
        for message in request.get("input", []):
            content = message.get("content")
            if isinstance(content, str) and content.startswith("{"):
                facts = json.loads(content)
                reproductions.extend(facts.get("failed_checks_before_first_recorded_edit", []))
                changed_paths.extend(facts.get("changed_paths", []))
        requests.append({"bytes": size, "tools": [spec["name"] for spec in request.get("tools", [])],
                         "reservation": started["token_reservation"],
                         "compact": "check that its regression would fail" in body.lower(),
                         "decision_only": "This request only records the decision." in body,
                         "regression_observation": "event_pages.rs" in body and (
                             "Prior tool observation" in body or "Registered regression diff" in body),
                         "task_policy_visible": "代码设计与评审约定" in body,
                         "sqlite_filter_before_limit": "json_extract(envelope" in body and "ORDER BY seq LIMIT ?4" in body,
                         "sqlite_checked_cursor": "i64::try_from(after)" in body,
                         "large_cursor_regression": "for after in [(i64::MAX as u64 + 1).to_string()" in body,
                         "pre_edit_reproductions": reproductions, "changed_paths": changed_paths})
    executed = [event["intent"]["call"] for event in events if event["kind"] == "tool_started"]
    return {"binary_sha256": sha256(binary.read_bytes()).hexdigest(), "first_usage_fixture": synthetic_usage,
            "remaining_after_first": allowance, "requests": requests, "tool_calls": executed,
            "outcome": status["report"]["outcome"], "message": status["report"]["message"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "workspace", "checkpoint", "receipt", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--allowance", type=int, default=12000)
    args = parser.parse_args()
    args.out.mkdir()
    receipt = json.loads(args.receipt.read_text())
    recorded = [row["call"] for row in receipt["tools"]]
    calls = [{"type": "function_call", "status": "completed", "name": call["tool"], "call_id": f"replay-{index}",
              "arguments": json.dumps({key: value for key, value in call.items() if key != "tool"})}
             for index, call in enumerate(recorded)]
    before = trial(args.baseline, args, "baseline", calls, args.allowance)
    after = trial(args.candidate, args, "candidate", calls, args.allowance)
    decision = trial(args.candidate, args, "decision", calls, 10000, "needs_input")
    low = trial(args.candidate, args, "insufficient", calls, 1000)
    report = {"uses_synthetic_budget_debit": True, "baseline": before, "candidate": after,
              "decision": decision, "insufficient": low}
    print(json.dumps(report, indent=2), flush=True)
    assert before["tool_calls"] == after["tool_calls"] == low["tool_calls"] == decision["tool_calls"] == recorded
    assert after["outcome"] == "completed" and len(after["requests"]) == 2
    assert low["outcome"] == "budget_exhausted" and len(low["requests"]) == 1
    assert after["requests"][1]["regression_observation"] and after["requests"][1]["task_policy_visible"]
    assert after["requests"][1]["compact"] and "read_file" in after["requests"][1]["tools"]
    assert decision["outcome"] == "needs_input" and decision["requests"][1]["decision_only"]
    assert decision["requests"][1]["tools"] == [] and decision["requests"][1]["regression_observation"]
    assert any(proof["criterion_id"] == "behavior" for proof in decision["requests"][1]["pre_edit_reproductions"])
    assert len(before["requests"]) == 1 or after["requests"][1]["bytes"] < before["requests"][1]["bytes"]


if __name__ == "__main__":
    main()
