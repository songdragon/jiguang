#!/usr/bin/env python3
"""Recover an uncommitted write result using local protocol fixtures or an opted-in official model."""

import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
from threading import Thread

sys.dont_write_bytecode = True
from live import BUDGET, CASES, KEYS, THINKING_MODES, budget_for, git, local_env, write_json


FAULT = """
CREATE TRIGGER stop_after_write BEFORE INSERT ON events
WHEN json_extract(NEW.envelope, '$.kind') = 'tool_finished'
AND json_extract(NEW.envelope, '$.result.status') = 'ok'
AND EXISTS (
    SELECT 1 FROM events
    WHERE events.task_id = NEW.task_id
      AND json_extract(events.envelope, '$.kind') = 'tool_started'
      AND json_extract(events.envelope, '$.intent.execution_id') =
          json_extract(NEW.envelope, '$.execution_id')
      AND json_extract(events.envelope, '$.intent.call.tool') IN ('write_file', 'apply_patch', 'edit_file')
)
BEGIN SELECT RAISE(ABORT, 'injected result commit failure after write'); END
"""
EXPECTED = "def adult(age): return age >= 18\n"
WRITES = {"write_file", "apply_patch", "edit_file"}
THOUGHT = "synthetic-private-thought-for-replay"
SIGNATURE = "synthetic-signature-for-replay"
REDACTED = {"type": "redacted_thinking", "data": "c3ludGhldGljLXJlZGFjdGVkLWRhdGE="}
PROGRESS = {"type": "text", "text": "Public progress before using tools."}
ADAPTIVE_FIXTURES = ("adaptive", "prefix")


def call(tool, call_id, **arguments):
    return {"type": "function_call", "status": "completed", "name": tool,
            "call_id": call_id, "arguments": json.dumps(arguments)}


class ProtocolFixture(HTTPServer):
    def __init__(self, thinking=None, signature=SIGNATURE, stop_message=True):
        super().__init__(("127.0.0.1", 0), Handler)
        self.requests = []
        self.outputs = []
        self.on_first = None
        self.thinking = thinking
        self.signature = signature
        self.stop_message = stop_message
        self.signed_prefix = None
        self.prefix_checks = 0
        self.reject_prefix_once = False

    def __enter__(self):
        self.thread = Thread(target=self.serve_forever, daemon=True)
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.shutdown()
        self.server_close()
        self.thread.join()

    def endpoint(self, protocol):
        return f"http://127.0.0.1:{self.server_port}/{protocol}"


def assistant_blocks(output, thinking, signature):
    blocks = []
    for item in output:
        if item["type"] == "function_call":
            blocks.append({"type": "tool_use", "id": item["call_id"], "name": item["name"],
                           "input": json.loads(item["arguments"])})
        else:
            blocks.extend({"type": "text", "text": part["text"]} for part in item["content"])
    if thinking and any(block["type"] == "tool_use" for block in blocks):
        progress = {**PROGRESS, "citations": None} if thinking == "prefix" else PROGRESS
        blocks = [{"type": "thinking", "thinking": THOUGHT if thinking == "enabled" else "",
                   "signature": signature}, progress, *blocks]
        if thinking in ADAPTIVE_FIXTURES:
            blocks.insert(1, REDACTED)
    return blocks


def messages_events(blocks, stop_message):
    yield {"type": "message_start", "message": {"role": "assistant", "content": []}}
    for index, block in enumerate(blocks):
        start = {**block, "thinking": "", "signature": ""} if block["type"] == "thinking" else block
        yield {"type": "content_block_start", "index": index, "content_block": start}
        if block["type"] == "thinking":
            if block["thinking"]:
                for fragment in (THOUGHT[:10], THOUGHT[10:]):
                    yield {"type": "content_block_delta", "index": index,
                           "delta": {"type": "thinking_delta", "thinking": fragment}}
            if block["signature"] is not None:
                yield {"type": "content_block_delta", "index": index,
                       "delta": {"type": "signature_delta", "signature": block["signature"]}}
        yield {"type": "content_block_stop", "index": index}
    reason = "tool_use" if any(block["type"] == "tool_use" for block in blocks) else "end_turn"
    yield {"type": "message_delta", "delta": {"stop_reason": reason}}
    if stop_message:
        yield {"type": "message_stop"}


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path not in ("/responses", "/messages"):
            self.send_error(404)
            return
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        request = json.loads(raw)
        self.server.requests.append((request, len(raw)))
        if self.server.on_first:
            callback, self.server.on_first = self.server.on_first, None
            callback()
        if self.path == "/messages" and self.server.signed_prefix is not None:
            previous, assistant = self.server.signed_prefix
            count = len(previous["messages"])
            messages = request["messages"]
            expected_ids = [b["id"] for b in assistant if b["type"] == "tool_use"]
            if (self.server.reject_prefix_once
                    or request["system"] != previous["system"] or request.get("tools") != previous.get("tools")
                    or messages[:count] != previous["messages"] or len(messages) < count + 2
                    or messages[count] != {"role": "assistant", "content": assistant}
                    or messages[count + 1]["role"] != "user"
                    or [b.get("tool_use_id") for b in messages[count + 1]["content"][:len(expected_ids)]] != expected_ids):
                self.server.reject_prefix_once = False
                self.send_response(400)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"error":{"type":"invalid_request_error","message":"The block is bound to a different conversation."}}')
                return
            self.server.prefix_checks += 1
        if not self.server.outputs:
            self.send_error(500, "Unexpected request")
            return
        output = self.server.outputs.pop(0)
        if self.path == "/messages":
            blocks = assistant_blocks(output, self.server.thinking, self.server.signature)
            if self.server.thinking == "prefix" and any(b["type"] == "tool_use" for b in blocks):
                self.server.signed_prefix = (request, blocks)
            events = messages_events(blocks, self.server.stop_message)
        else:
            events = [{"type": "response.completed",
                       "response": {"status": "completed", "output": output}}]
        body = "".join(f"data: {json.dumps(event)}\n\n" for event in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class TaskFixture:
    def __init__(self, binary, base, *, reproduce_before_edit=False):
        self.binary, self.base = str(binary), base
        self.repo, self.state = base / "repo", base / "state"
        self.repo.mkdir(parents=True, mode=0o700)
        goal, initial, _ = CASES["age-boundary"]
        self.source = self.repo / "app.py"
        self.original = initial["app.py"]
        self.source.write_text(self.original)
        git(self.repo, "init", "--quiet")
        git(self.repo, "add", "app.py")
        git(self.repo, "-c", "user.name=Jiguang Eval", "-c", "user.email=eval@example.invalid",
            "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "commit", "-qm", "Baseline")
        self.initial_tree = git(self.repo, "rev-parse", "HEAD^{tree}").strip()
        checker = shutil.copyfile(Path(__file__).with_name("live_check.py"), base / "check.py")
        self.checker = [sys.executable, "-I", str(checker), "age-boundary"]
        fake = base / "seed.json"
        actions = []
        if reproduce_before_edit:
            goal += " Use the recorded failing behavior check before the edit as the reproduction result."
            actions.append({"action": "tool", "call": {"tool": "verify", "criterion_id": "behavior"}})
        actions.append({"action": "needs_input", "message": "Ready for the selected model."})
        write_json(fake, actions)
        self.command("seed", ["run", goal, "--constraint", "Only edit app.py",
                              "--accept", json.dumps({"id": "behavior",
                                  "requirement": "Age 18 counts as an adult",
                                  "argv": [*self.checker, "public"]}),
                              "--fake-script", str(fake)], 1)
        self.database = next(self.state.glob("*/tasks.sqlite3"))
        self.task_id = self.status()["task"]["id"]

    def cli(self, data=None):
        return [self.binary, "--workspace", str(self.repo), "--data-dir", str(data or self.state)]

    def command(self, label, args, code, env=None, data=None):
        p = subprocess.run([*self.cli(data), *args], env=env or local_env(),
                           capture_output=True, text=True, timeout=140)
        (self.base / f"{label}.stdout").write_text(p.stdout)
        (self.base / f"{label}.stderr").write_text(p.stderr)
        assert p.returncode == code, (label, p.returncode, p.stdout, p.stderr)
        return p

    def status(self):
        return json.loads(subprocess.check_output([*self.cli(), "status", "--json"],
                                                  env=local_env(), timeout=10))

    def fault_after_write(self, args, env=None):
        with sqlite3.connect(self.database) as db:
            db.executescript(FAULT)
        try:
            run = self.command("faulted", ["resume", *args], 2, env)
        finally:
            with sqlite3.connect(self.database) as db:
                db.execute("DROP TRIGGER stop_after_write")
        assert "injected result commit failure after write" in run.stderr
        interrupted = self.status()
        write_json(self.base / "interrupted.json", interrupted)
        operation = interrupted["pending_operation"]
        assert interrupted["outcome"] == "interrupted" and operation["call"]["tool"] in WRITES
        assert self.external_pass(), "first write did not satisfy the behavior"
        return interrupted

    def external_pass(self):
        return subprocess.run([*self.checker, "external"], cwd=self.repo, env=local_env(),
                              capture_output=True, timeout=10).returncode == 0

    def report(self, interrupted, outcome="completed"):
        final = self.status()
        assert final["task"]["id"] == self.task_id and final["outcome"] == outcome
        events = subprocess.check_output([*self.cli(), "status", "--events"], env=local_env(), timeout=10)
        (self.base / "events.jsonl").write_bytes(events)
        write_json(self.base / "final.json", final)
        rows = [json.loads(line) for line in events.splitlines()]
        writes = [e for e in rows if e["kind"] == "tool_started" and e["intent"]["call"]["tool"] in WRITES]
        interrupted_id = interrupted["pending_operation"]["execution_id"]
        assert [e["intent"]["execution_id"] for e in writes] == [interrupted_id]
        confirmations = [e for e in rows if e["kind"] == "tool_finished" and e["execution_id"] == interrupted_id]
        proof = {}
        if outcome == "completed":
            assert len(confirmations) == 1 and confirmations[0]["reconciled"]
            assert final["pending_operation"] is None and final["pending_batch"] is None
            resumed_id = final["run"]["id"]
            first_request = next(e for e in rows if e["run_id"] == resumed_id and e["kind"] == "model_started")
            assert confirmations[0]["seq"] < first_request["seq"]
            checks = final["report"]["verified_checks"]
            snapshot = final["report"]["workspace_snapshot"]
            assert self.external_pass() and [check["criterion_id"] for check in checks] == ["behavior"]
            assert checks[0]["evidence"]["before"] == checks[0]["evidence"]["after"] == snapshot
            proof = {
                "reconciled_seq": confirmations[0]["seq"],
                "first_resumed_model_seq": first_request["seq"],
                "verification_fingerprint": snapshot["fingerprint"],
                "workspace_diff": final["report"]["workspace_diff"],
                "original_private_replay_turns": sum(
                    bool(e.get("assistant_replay")) for e in rows if e["run_id"] == interrupted["run"]["id"]
                ),
                "resumed_private_replay_turns": sum(
                    bool(e.get("assistant_replay")) for e in rows if e["run_id"] == resumed_id
                ),
            }
        else:
            assert not confirmations and final["recovery_observation"]["status"] == "uncertain"
            assert final["report"]["steps"] == 0
        return {
            "initial_tree": self.initial_tree, "task_id": self.task_id,
            "interrupted_run": interrupted["run"]["id"], "finished_run": final["run"]["id"],
            "original_model": interrupted["run"]["model"]["model"], "resumed_model": final["run"]["model"]["model"],
            "execution_id": interrupted_id, "call_id": interrupted["pending_operation"]["replay"]["call"]["call_id"],
            "writes_started": len(writes), "reconciliations": len(confirmations), "outcome": outcome,
            "external_pass": self.external_pass(), **proof,
        }


def connection(provider, model, endpoint=None, protocol=None, thinking=None):
    args = ["--provider", provider, "--model", model]
    if endpoint:
        args.extend(["--endpoint", endpoint])
    if protocol:
        args.extend(["--protocol", protocol])
    if thinking:
        args.extend(["--thinking", thinking])
    return args


def fixture_binding(server, protocol, thinking):
    if thinking in ADAPTIVE_FIXTURES:
        model = "claude-sonnet-5-5" if thinking == "prefix" else "claude-sonnet-5"
        return connection("anthropic", model, server.endpoint(protocol), protocol,
                          "adaptive" if thinking == "adaptive" else None)
    model = "deepseek-v4-pro" if thinking else "fixture-a"
    return connection("deepseek", model, server.endpoint(protocol), protocol, thinking)


def mock_case(binary, root, mode, protocol, thinking):
    fixture = TaskFixture(binary, root)
    with ProtocolFixture(thinking=thinking) as server:
        a = fixture_binding(server, protocol, thinking)
        server.outputs.append([
            call("read_file", "original_read", path="app.py", start_line=None, end_line=None),
            call("write_file", "original_write", path="app.py", contents=EXPECTED,
                 expected_sha256=hashlib.sha256(fixture.original.encode()).hexdigest()),
            call("write_file", "unstarted_write", path="unstarted.txt", contents="skip", expected_sha256=None),
        ])

        def check_lock():
            competitor = fixture.command("competing", ["resume"], 2, data=root / "other-state")
            assert "holds this Git workspace" in competitor.stderr

        server.on_first = check_lock
        interrupted = fixture.fault_after_write([*a, *BUDGET])
        assert interrupted["pending_batch"]["next"] == 1
        assert fixture.source.read_text() == EXPECTED
        blocked = None
        if thinking:
            wire_thinking = "adaptive" if thinking in ADAPTIVE_FIXTURES else thinking
            prelude = assistant_blocks([call("verify", "fixture", criterion_id="behavior")], thinking, SIGNATURE)[:-1]
            assert server.requests[0][0]["thinking"] == {"type": wire_thinking}
            state = fixture.database.parent / fixture.task_id
            directory = state / "private-model-replay"
            public = subprocess.check_output([*fixture.cli(), "status", "--events"], env=local_env(), timeout=10)
            events = [json.loads(line) for line in public.splitlines()]
            reference, = [e["assistant_replay"] for e in events if "assistant_replay" in e]
            blob = directory / reference
            assert blob.is_file() and blob.stat().st_mode & 0o077 == 0 and directory.stat().st_mode & 0o077 == 0
            assert not (state / "artifacts" / reference).exists()
            assert hashlib.sha256(blob.read_bytes()).hexdigest() == reference
            replay = json.loads(blob.read_text())
            if thinking == "prefix":
                assert replay["prefix"] == {name: server.requests[0][0][name] for name in ("system", "tools", "messages")}
                replay = replay["assistant"]
            assert replay[:len(prelude)] == prelude
            for content in (public, (root / "faulted.stdout").read_bytes(), (root / "faulted.stderr").read_bytes()):
                assert all(value.encode() not in content for value in (THOUGHT, SIGNATURE, REDACTED["data"]))
            if mode in ("missing", "tampered"):
                if mode == "missing":
                    blob.unlink()
                    diagnostic = "Read private model replay"
                else:
                    blob.write_bytes(b"[]")
                    diagnostic = "failed its integrity check"
                run = fixture.command("unavailable", ["resume"], 1)
                assert diagnostic in run.stdout and len(server.requests) == 1
                status = fixture.status()
                assert status["report"]["steps"] == 0 and status["outcome"] == "blocked"
                assert status["pending_operation"] is None and fixture.source.read_text() == EXPECTED
                blocked = status["run"]["id"]
        if mode == "unknown":
            fixture.source.write_text("user_edit = True\n")
            fixture.command("unknown", ["resume"], 1)
            assert len(server.requests) == 1 and fixture.source.read_text() == "user_edit = True\n"
        else:
            if mode == "same":
                budget = server.requests[0][1] + 128
                run = fixture.command("budget-probe", ["resume", "--max-input-bytes", str(budget)], 1)
                diagnostic = "signed request prefix" if thinking == "prefix" else "required recovery and task context"
                assert diagnostic in run.stdout and len(server.requests) == 1
                assert fixture.status()["pending_operation"] is None
                args = []
                if thinking == "prefix":
                    server.reject_prefix_once = True
                    run = fixture.command("prefix-rejected", ["resume", "--max-input-bytes", "96000"], 1)
                    assert "Anthropic rejected the signed request prefix" in run.stdout
                    assert len(server.requests) == 2 and fixture.status()["outcome"] == "blocked"
                    args = ["--input", "User update after the interrupted tool batch."]
            else:
                args = connection("openai", "fixture-b", server.endpoint("responses"))
            server.outputs.extend([
                [call("verify", "current_verify", criterion_id="behavior")],
                [{"type": "message", "content": [{"type": "output_text", "text": "Verified."}]}],
            ])
            request_index = len(server.requests)
            fixture.command("resumed", ["resume", *args, "--max-input-bytes", "96000"], 0)
            request = server.requests[request_index][0]
            write_json(root / "first-resumed-request.json", request)
            instructions = (request["messages"][-1]["content"] if mode == "same" and thinking == "prefix"
                            else request.get("instructions") or request["system"])
            assert "Edits reported as applied have already been performed." in instructions
            if mode == "same" and protocol == "messages":
                ids = ["original_read", "original_write", "unstarted_write"]
                _, assistant, user, *tail = request["messages"]
                assert (assistant["role"], user["role"]) == ("assistant", "user")
                if thinking:
                    assert request["thinking"] == {"type": wire_thinking}
                    assert assistant["content"][:len(prelude)] == prelude
                calls = [block for block in assistant["content"] if block["type"] == "tool_use"]
                assert [block["id"] for block in calls] == ids
                results = user["content"][:len(ids)]
                assert [block["tool_use_id"] for block in results] == ids
                assert [block["is_error"] for block in results] == [False, False, True]
                assert [json.loads(block["content"])["status"] for block in results] == ["ok", "ok", "skipped"]
                if thinking == "prefix":
                    assert tail[-1]["role"] == "system" and server.prefix_checks == 2
                    assert "User update after the interrupted tool batch." in user["content"][len(ids)]["text"]
            elif mode == "same":
                ids = ["original_read", "original_write", "unstarted_write"]
                wire = request["input"]
                assert [i["call_id"] for i in wire if i.get("type") == "function_call"] == ids
                results = [i for i in wire if i.get("type") == "function_call_output"]
                assert [i["call_id"] for i in results] == ids
                assert [json.loads(i["output"])["status"] for i in results] == ["ok", "ok", "skipped"]
            else:
                wire = request["input"]
                encoded = json.dumps(wire)
                assert all(call_id not in encoded for call_id in ("original_read", "original_write", "unstarted_write"))
                assert all(value not in encoded for value in (THOUGHT, SIGNATURE, REDACTED["data"]))
                restored = [json.loads(i["content"].split("\n", 1)[1]) for i in wire
                            if i["content"].startswith("Prior tool observation")]
                assert [r["result"]["status"] for r in restored] == ["ok", "ok", "skipped"]
                assert restored[1]["call"] == {"tool": "write_file", "path": "app.py"}
        assert not (fixture.repo / "unstarted.txt").exists() and not server.outputs
        receipt = fixture.report(interrupted, "blocked" if mode == "unknown" else "completed")
        if thinking == "prefix":
            receipt["verified_request_prefixes"] = server.prefix_checks
            if mode == "same":
                receipt["provider_prefix_rejection_reported"] = True
        if blocked:
            receipt["blocked_before_model"] = blocked
        return receipt


def mock_unconfirmed_thinking(binary, root, thinking, unsigned):
    fixture = TaskFixture(binary, root)
    with ProtocolFixture(thinking=thinking, signature=None if unsigned else SIGNATURE,
                         stop_message=unsigned) as server:
        server.outputs.append([call("write_file", "blocked_write", path="app.py", contents=EXPECTED,
                                    expected_sha256=hashlib.sha256(fixture.original.encode()).hexdigest())])
        args = fixture_binding(server, "messages", thinking)
        run = fixture.command("unconfirmed", ["resume", *args, "--max-steps", "1"], 1)
        status = fixture.status()
        diagnostic = ("thinking block ended without a signature" if unsigned
                      else "stream ended without message_stop")
        assert diagnostic in run.stderr
        assert status["report"]["tools"] == 0 and fixture.source.read_text() == fixture.original
        path = fixture.database.parent / fixture.task_id / "private-model-replay"
        assert not list(path.iterdir())
        return {"outcome": status["outcome"], "tools": 0, "persisted_replays": 0}


def mock_committed_prefix_budget(binary, root):
    fixture = TaskFixture(binary, root)
    with ProtocolFixture(thinking="prefix") as server:
        server.outputs.append([call("write_file", "settled_write", path="app.py", contents=EXPECTED,
                                    expected_sha256=hashlib.sha256(fixture.original.encode()).hexdigest())])
        args = fixture_binding(server, "messages", "prefix")
        fixture.command("budget-stop-after-write", ["resume", *args, "--max-steps", "1"], 1)
        settled = fixture.status()
        assert settled["outcome"] == "budget_exhausted" and settled["pending_batch"] is None
        assert settled["pending_operation"] is None and fixture.external_pass()
        budget = server.requests[0][1] + 128
        blocked = fixture.command("anchored-budget", ["resume", "--max-input-bytes", str(budget)], 1)
        assert "signed request prefix" in blocked.stdout and len(server.requests) == 1
        assert fixture.status()["report"]["steps"] == 0
        return {"outcome": fixture.status()["outcome"], "model_requests_with_smaller_budget": 0,
                "prior_settled_write_preserved": fixture.external_pass()}


def official_env(provider):
    env = {**local_env(), KEYS[provider]: os.environ[KEYS[provider]]}
    for key in ("http_proxy", "https_proxy", "all_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"):
        if key in os.environ:
            env[key] = os.environ[key]
    return env


def official_resume_binding(args, provider):
    if not any((args.resume_provider, args.resume_model, args.resume_protocol, args.resume_thinking)):
        return []
    same_provider = provider == args.official
    model = args.resume_model or args.model
    protocol = args.resume_protocol or (args.protocol if same_provider else None)
    thinking = args.resume_thinking
    if thinking is None and same_provider and model == args.model:
        if protocol == "messages" or (protocol is None and provider == "anthropic"):
            thinking = args.thinking
    return connection(provider, model, protocol=protocol, thinking=thinking)


def official_case(binary, root, args, resume_binary):
    fixture = TaskFixture(binary, root, reproduce_before_edit=args.reproduce_before_edit)
    original_binding = connection(args.official, args.model, protocol=args.protocol, thinking=args.thinking)
    if args.profile:
        original_binding.extend(["--profile", args.profile])
    interrupted = fixture.fault_after_write(
        [*original_binding, *budget_for(args.thinking)], official_env(args.official),
    )
    resume_provider = args.resume_provider or args.official
    resume_binding = official_resume_binding(args, resume_provider)
    if resume_binary is not None:
        fixture.binary = str(resume_binary)
    fixture.command("resumed", ["resume", *resume_binding], 0, official_env(resume_provider))
    final = fixture.status()
    assert final["run"]["resumed_from"] == interrupted["run"]["id"]
    assert interrupted["run"]["model"]["api_key_env"] == KEYS[args.official]
    assert final["run"]["model"]["api_key_env"] == KEYS[resume_provider]
    report = fixture.report(interrupted)
    if args.reproduce_before_edit:
        report["pre_edit_failure"] = pre_edit_failure(root / "events.jsonl")
    return {**report, "original_client": interrupted["run"]["client"],
            "resumed_client": final["run"]["client"],
            "original_provider": args.official, "resumed_provider": resume_provider,
            "original_profile": interrupted["run"]["profile"], "resumed_profile": final["run"]["profile"],
            "interrupted_tool": interrupted["pending_operation"]["call"]["tool"],
            "original_thinking": interrupted["run"]["model"].get("thinking"),
            "resumed_thinking": final["run"]["model"].get("thinking")}


def pre_edit_failure(events):
    rows = [json.loads(line) for line in events.read_text().splitlines()]
    first_write = next(row["seq"] for row in rows if row["kind"] == "tool_started"
                       and row["intent"]["call"]["tool"] in WRITES)
    for row in rows:
        if row["seq"] >= first_write:
            break
        proof = row.get("result", {}).get("verification_evidence")
        if (proof and proof["criterion_id"] == "behavior"
                and proof["exit_code"] not in (None, 0) and proof["before"] == proof["after"]):
            return {"seq": row["seq"], "first_write_seq": first_write, "exit_code": proof["exit_code"],
                    "workspace_fingerprint": proof["before"]["fingerprint"]}
    raise AssertionError("The recorded failure must precede the first write.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/jiguang"))
    parser.add_argument("--out", type=Path, required=True)
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--official", choices=KEYS)
    source.add_argument("--fixture-protocol", choices=("responses", "messages"))
    fixture = parser.add_mutually_exclusive_group()
    fixture.add_argument("--fixture-thinking", dest="fixture_mode", action="store_const", const="enabled")
    fixture.add_argument("--fixture-anthropic-adaptive", dest="fixture_mode", action="store_const", const="adaptive")
    fixture.add_argument("--fixture-anthropic-prefix", dest="fixture_mode", action="store_const", const="prefix")
    parser.add_argument("--model")
    parser.add_argument("--protocol", choices=("responses", "messages"))
    parser.add_argument("--thinking", choices=THINKING_MODES)
    parser.add_argument("--profile")
    parser.add_argument("--resume-provider", choices=KEYS, help="Use a selected official provider for recovery")
    parser.add_argument("--resume-model")
    parser.add_argument("--resume-protocol", choices=("responses", "messages"))
    parser.add_argument("--resume-thinking", choices=THINKING_MODES)
    parser.add_argument("--resume-binary", type=Path, help="Use a different CLI artifact for official recovery")
    parser.add_argument("--reproduce-before-edit", action="store_true",
                        help="Record a real failing behavior check before the official first write")
    args = parser.parse_args()
    if args.official and (not args.model or not os.environ.get(KEYS[args.official])):
        parser.error("Select a model and set the official provider's API key")
    if not args.official and any((args.model, args.protocol, args.thinking, args.profile, args.resume_provider,
                                 args.resume_model, args.resume_protocol, args.resume_thinking, args.resume_binary,
                                 args.reproduce_before_edit)):
        parser.error("Model, protocol, profile and alternate recovery options require --official")
    if args.resume_provider and (not args.resume_model or not os.environ.get(KEYS[args.resume_provider])):
        parser.error("--resume-provider requires --resume-model and the selected provider's API key")
    if args.fixture_mode and args.fixture_protocol != "messages":
        parser.error("Signed fixtures require --fixture-protocol messages")
    binary, out = args.binary.resolve(strict=True), args.out.resolve()
    out.mkdir(mode=0o700)
    report = {"binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(), "cases": {}}
    if args.official:
        resume_binary = args.resume_binary.resolve(strict=True) if args.resume_binary else None
        if resume_binary:
            report["resumed_binary_sha256"] = hashlib.sha256(resume_binary.read_bytes()).hexdigest()
        report["cases"]["official"] = official_case(binary, out / "official", args, resume_binary)
    else:
        protocol = args.fixture_protocol or "responses"
        report["fixture_protocol"] = protocol
        modes = ["same", "changed", "unknown"]
        if args.fixture_mode:
            report["fixture_thinking"] = args.fixture_mode
            modes.extend(["missing", "tampered"])
        for mode in modes:
            report["cases"][mode] = mock_case(binary, out / mode, mode, protocol, args.fixture_mode)
        if args.fixture_mode:
            report["cases"]["unsigned"] = mock_unconfirmed_thinking(binary, out / "unsigned", args.fixture_mode, True)
            report["cases"]["disconnected"] = mock_unconfirmed_thinking(binary, out / "disconnected", args.fixture_mode, False)
        if args.fixture_mode == "prefix":
            report["cases"]["committed_prefix_budget"] = mock_committed_prefix_budget(binary, out / "committed-prefix-budget")
    write_json(out / "summary.json", report)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
