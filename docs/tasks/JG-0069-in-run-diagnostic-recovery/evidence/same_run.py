#!/usr/bin/env python3
"""Replay a recorded write inside a single Run, then relay only repair turns."""
import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
import sqlite3
from pathlib import Path
import sys
from threading import Thread
from urllib.error import HTTPError
from urllib.request import Request, urlopen

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
OLDER = TASKS / "JG-0068-budgeted-assertion-recovery" / "evidence"
sys.path.insert(0, str(OLDER))
from resume import live, migration, mutate_implementation, observations, status, unseen

sys.path.insert(0, str(TASKS.parents[1] / "evals"))
from recover import FAULT

ENDPOINTS = {
    "openai": "https://api.openai.com/v1/responses",
    "deepseek": "https://api.deepseek.com/anthropic/v1/messages",
}


def sse(events):
    return "".join(f"data: {json.dumps(event)}\n\n" for event in events).encode()


def fixture_reply(provider, actions, turn, tokens):
    name, args = actions[turn]
    call_id = f"frozen_{turn}"
    if provider == "openai":
        return sse([{"type": "response.completed", "response": {
            "status": "completed",
            "usage": {"input_tokens": tokens - 2, "output_tokens": 2, "total_tokens": tokens},
            "output": [{"type": "function_call", "status": "completed", "call_id": call_id,
                        "name": name, "arguments": json.dumps(args)}],
        }}])
    return sse([
        {"type": "message_start", "message": {"role": "assistant", "content": [],
                                              "usage": {"input_tokens": tokens - 2}}},
        {"type": "content_block_start", "index": 0, "content_block": {
            "type": "tool_use", "id": call_id, "name": name, "input": {}}},
        {"type": "content_block_delta", "index": 0, "delta": {
            "type": "input_json_delta", "partial_json": json.dumps(args)}},
        {"type": "content_block_stop", "index": 0},
        {"type": "message_delta", "delta": {"stop_reason": "tool_use"},
         "usage": {"output_tokens": 2}},
        {"type": "message_stop"},
    ])


@contextmanager
def relay(provider, actions, remaining, before_official):
    api_key = os.environ["OPENAI_API_KEY" if provider == "openai" else "DEEPSEEK_API_KEY"]
    charges = [15000, 15000, 15000, 20000 - remaining]
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            turn = len(requests)
            data = self.rfile.read(int(self.headers["Content-Length"]))
            source = "fixture" if turn < len(actions) else "official"
            wire = json.loads(data)
            row = {
                "source": source, "bytes": len(data),
                "output_ceiling": wire.get("max_tokens", wire.get("max_output_tokens")),
            }
            requests.append(row)
            if source == "fixture":
                body, code = fixture_reply(provider, actions, turn, charges[turn]), 200
            else:
                if turn == len(actions):
                    before_official()
                headers = {"Content-Type": "application/json"}
                if provider == "openai":
                    headers["Authorization"] = f"Bearer {api_key}"
                else:
                    headers["x-api-key"] = api_key
                    headers["anthropic-version"] = self.headers["anthropic-version"]
                upstream = Request(ENDPOINTS[provider], data=data, headers=headers)
                try:
                    with urlopen(upstream, timeout=75) as reply:
                        body, code = reply.read(), reply.status
                except HTTPError as error:
                    body, code = error.read(), error.code
                    try:
                        details = json.loads(body).get("error", {})
                        message = details.get("message", "").lower()
                        row["error_kind"] = details.get("type") or details.get("code")
                        row["output_limit_in_error"] = "max_tokens" in message or "max_output_tokens" in message
                    except (AttributeError, ValueError):
                        pass
            row["status"] = code
            self.send_response(code)
            self.send_header("Content-Type", "text/event-stream" if code == 200 else "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with HTTPServer(("127.0.0.1", 0), Handler) as service:
        thread = Thread(target=service.serve_forever, daemon=True)
        thread.start()
        try:
            yield service.server_port, requests
        finally:
            service.shutdown()
            thread.join()


def interrupt(case):
    database = next((case / "state").glob("*/tasks.sqlite3"))
    with sqlite3.connect(database) as db:
        db.executescript(FAULT.replace(
            "IN ('write_file', 'apply_patch', 'edit_file')", "= 'edit_file'"))


def reconcile_interruption(code, base, workspace, case, prepared, path):
    assert code == 2, (case / "run.log").read_text()
    assert "injected result commit failure after write" in (case / "run.log").read_text()
    interrupted = status(base, workspace)
    assert interrupted["outcome"] == "interrupted"
    pending = interrupted["pending_operation"]
    assert pending["call"]["tool"] == "edit_file"
    execution_id = pending["execution_id"]
    assert pending["effect"]["files"][0]["after"] == live.common.sha(workspace / path)
    assert unseen.judge(prepared, case)["pass"], "The first live write did not fix the primary case."
    database = next((case / "state").glob("*/tasks.sqlite3"))
    with sqlite3.connect(database) as db:
        db.execute("DROP TRIGGER stop_after_write")
    events = status(base, workspace, "--events")
    attempt = next(event for event in events if event["kind"] == "tool_started"
                   and event["intent"]["execution_id"] == execution_id)
    assert not any(event["kind"] == "tool_started" and event["seq"] > attempt["seq"]
                   for event in events)
    script = case / "resume-checks.json"
    migration.write_json(script, [
        *[{"action": "tool", "call": {"tool": "verify", "criterion_id": criterion["id"]}}
          for criterion in prepared["checks"]],
        {"action": "finish", "message": "Checks passed after a write was reconciled."},
    ])
    result = migration.run([*base, "resume", interrupted["task"]["id"], "--provider", "fake",
                            "--fake-script", script], workspace, timeout=150)
    (case / "reconcile.log").write_text(result.stdout + result.stderr)
    assert result.returncode == 0, result.stdout + result.stderr
    final = status(base, workspace)
    proof = final["report"]["workspace_snapshot"]
    assert final["outcome"] == "completed"
    assert {item["criterion_id"] for item in final["report"]["verified_checks"]} == {"behavior", "quality"}
    assert all(item["evidence"]["before"] == item["evidence"]["after"] == proof
               for item in final["report"]["verified_checks"])
    events = status(base, workspace, "--events")
    confirms = [event for event in events if event["kind"] == "tool_finished"
                and event["execution_id"] == execution_id]
    assert len(confirms) == 1 and confirms[0]["reconciled"]
    assert sum(event["kind"] == "tool_started" and event["intent"]["call"]["tool"] == "edit_file"
               for event in events) == 1
    report = {
        "model": interrupted["run"]["model"]["model"], "resume_adapter": "fake",
        "write_started_seq": attempt["seq"], "reconciled_seq": confirms[0]["seq"],
        "outcome": final["outcome"], "current_checks": ["behavior", "quality"],
        "independent": unseen.judge(prepared, case),
    }
    migration.write_json(case / "fault-receipt.json", report)
    print(json.dumps(report))
    assert report["independent"]["pass"]


def run(args):
    case, runner = args.out.resolve(), args.runner.resolve()
    prepared = unseen.prepare_case("percent-encoding", case, args.archive.resolve(),
                                   args.upstream_rustc.resolve())
    workspace = Path(prepared["workspace"])
    frozen = json.loads((OLDER / args.frozen_edit).read_text())
    path = frozen["path"]
    assert live.common.sha(workspace / path) == frozen["before"]
    if args.mutation:
        mutate_implementation(frozen, workspace / path)
    edit = {"edits": [{"path": path, "expected_sha256": frozen["before"], **part}
                      for part in frozen["edits"]]}
    behavior = ("verify", {"criterion_id": "behavior"})
    actions = [behavior, ("apply_patch", edit), behavior, ("verify", {"criterion_id": "quality"})]
    env = live.common.local_env()
    env["JIGUANG_REPLAY_TOKEN"] = "frozen-prefix-only"
    env["NO_PROXY"] = "127.0.0.1"
    base = [runner, "--workspace", workspace, "--data-dir", case / "state"]
    def before_official():
        if args.interrupt:
            interrupt(case)

    with relay(args.provider, actions, args.remaining, before_official) as (port, requests):
        env["JIGUANG_EVAL_RELAY_PORT"] = str(port)
        command = [
            *base, "run", prepared["goal"], *live.provider_args(args.provider),
            "--api-key-env", "JIGUANG_REPLAY_TOKEN", "--max-runs", "1", "--max-steps", "20",
            "--max-tools", "24", "--max-tokens", "65000", "--max-output-tokens", "4500",
            "--max-input-bytes", "96000", "--timeout", "220",
        ]
        for definition in prepared["checks"]:
            command += ["--accept", json.dumps(definition)]
        code = live.common.run_live(command, case / "run.log", workspace, env)
    if args.interrupt:
        return reconcile_interruption(code, base, workspace, case, prepared, path)
    final = status(base, workspace)
    run_id = final["run"]["id"]
    events = status(base, workspace, "--events")
    attempts, batches = observations(events)
    finished = [event for event in events if event["kind"] == "tool_finished"]
    assert all(event["run_id"] == run_id for event in finished)
    assert final["run"]["resumed_from"] is None
    assert len(finished) >= 4, (case / "run.log").read_text()
    proof = finished[3]["result"]["verification_evidence"]
    assert proof["exit_code"] == 101 and proof["before"] == proof["after"]
    assert "assertion `left == right` failed" in finished[3]["result"]["output"]
    assert len(requests) >= len(actions)
    assert not any(request["source"] != "fixture" for request in requests[:len(actions)])
    independent = unseen.judge(prepared, case)
    report = final["report"]
    expected = 65000 - args.remaining
    reservation = attempts[0]["reservation"]
    expected_method = "deep_seek_flash_messages" if args.provider == "deepseek" else "encoded_bytes"
    assert reservation["input"]["method"] == expected_method, reservation
    criteria = [entry["criterion_id"] for entry in report["verified_checks"]]
    known_tokens = report["known_tokens"]
    assert expected <= known_tokens <= 65000
    receipt = {
        "provider": args.provider, "model": final["run"]["model"]["model"],
        "frozen_edit": args.frozen_edit, "frozen_commit": prepared["head"], "mutation": args.mutation,
        "runner_sha256": live.common.sha(runner), "frozen_prefix_tokens": expected,
        "remaining_at_failure": args.remaining, "official_tokens": known_tokens - expected,
        "official_requests": len(requests) - len(actions), "requests": requests,
        "same_run": True, "outcome": final["outcome"], "tools": report["tools"],
        "attempts": attempts, "checks": batches, "final_criteria": criteria,
        "diagnostic_reads": [
            planned["call"] for event in events if event["kind"] == "tool_batch_accepted"
            for planned in event["calls"] if planned["call"]["tool"] == "read_file"
            and not planned.get("replay")
        ],
        "patch_sha256": live.common.sha(case / "candidate.diff"), "independent": independent,
        "delivered": code == 0 and final["outcome"] == "completed"
        and set(criteria) == {"behavior", "quality"} and independent["pass"],
    }
    migration.write_json(case / "receipt.json", receipt)
    print(json.dumps({name: receipt[name] for name in (
        "provider", "outcome", "official_tokens", "official_requests", "tools", "delivered")}, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "archive", "upstream-rustc", "runner"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--provider", choices=tuple(ENDPOINTS), required=True)
    parser.add_argument("--frozen-edit", choices=("frozen-edit.json", "alternate-edit.json"),
                        default="alternate-edit.json")
    parser.add_argument("--remaining", type=int, default=2747)
    parser.add_argument("--mutation", action="store_true")
    parser.add_argument("--interrupt", action="store_true")
    args = parser.parse_args()
    if not 16 <= args.remaining < 20_000:
        parser.error("--remaining must be between 16 and 19999")
    if (args.mutation or args.interrupt) and args.frozen_edit != "frozen-edit.json":
        parser.error("--mutation and --interrupt use the primary fixture")
    if args.mutation and args.interrupt:
        parser.error("Run the mutation and interruption separately")
    run(args)
