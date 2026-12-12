"""Kill the local CLI after a durable failed C1 check and resume its ledger."""

import argparse
from contextlib import closing
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import sqlite3
import signal
import subprocess
from types import SimpleNamespace

import metered_c2 as meter
import offline_c2_wire as wire
import phase_a as api
import phase_c_judge as judge
from replay_c2_solution import finished, reads
from replay_completion_gate import ANCHOR, CORRECT, FAILURE, PARTIAL, edit
from replay_holdout_recovery import durable_events
from replay_pair_readiness import TARGET, frozen_case
from replay_structured_c1 import CHECK, CHECK_CODE, REQUIREMENT, STEP, SYNTAX, proposal

UPDATED_PROJECT_RULE = "Keep the constructor and its regression checks both in scope."


def repair_projection(payload, binding):
    body = json.loads(payload)
    if binding.responses:
        texts = [item.get("content") for item in body["input"] if item.get("role") == "user"]
    else:
        texts = [block["text"] for item in body["messages"] if item["role"] == "user"
                 for block in item["content"] if block["type"] == "text"]
    pieces = []
    for text in texts:
        if isinstance(text, str) and text.startswith("{"):
            fields = json.loads(text)
            if "task" in fields or "failed_registered_checks" in fields:
                pieces.append((fields, text))
    assert len(pieces) == 2, "Task contract and live repair state share a block."
    (contract, contract_text), (state, _) = pieces
    assert set(contract) == {"task", "project_instructions"}
    assert "failed_registered_checks" in state and "task" not in state
    assert all("argv" not in check for check in contract["task"]["acceptance_criteria"])
    return contract, state, contract_text.encode()


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        self.server.request_body = self.rfile.read(int(self.headers["Content-Length"]))
        reply = self.server.respond(self.server.request_body)
        if reply is None:
            return
        status, payload = reply
        self.send_response(status)
        self.send_header("Content-Type", "text/event-stream" if status == 200 else "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *_args):
        pass


class FixtureServer(HTTPServer):
    def handle_error(self, _request, _client_address):
        # Propagate fixture assertions to the driver, rather than returning a
        # retryable transport error and waiting on unrelated later requests.
        raise


def context_rejection(binding):
    if binding.responses:
        return 200, wire.sse_frames([{
            "type": "response.failed", "response": {"status": "failed",
                "error": {"code": "context_length_exceeded", "message": "Offline window rejection."},
                "usage": {"input_tokens": 73, "output_tokens": 2}},
        }])
    if binding.model == "glm-5.4":
        return 400, api.wire({"error": {"code": "1261", "message": "Prompt 超长"}})
    return 400, api.wire({"type": "error", "error": {"type": "invalid_request_error",
                         "message": "prompt is too long: offline window rejection"}})


def exercise(binary, case, root, binding, *, external_edit=False, reject_context=False,
             require_stable_prefix=False):
    root.mkdir()
    repo = root / "repo"
    judge.checkout(Path(case["source"]), repo)
    task = {k: case["fixture"]["task"][k] for k in ("goal", "constraints", "acceptance_criteria")}
    task["acceptance_criteria"] = [*task["acceptance_criteria"], {
        "id": CHECK, "kind": "behavior", "requirement": REQUIREMENT,
        "argv": ["/usr/bin/python3", "-I", "-c", CHECK_CODE],
    }]
    task_path = root / "task.json"
    task_path.write_bytes(api.wire(task))

    def ledger(exited=False):
        database, = (root / "state").glob("*/tasks.sqlite3")
        with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as connection:
            task_id, = connection.execute("SELECT DISTINCT task_id FROM events").fetchone()
        return durable_events(root, task_id, driver_exited=exited)

    with FixtureServer(("127.0.0.1", 0), Handler) as server:
        server.timeout = 12
        endpoint = f"http://127.0.0.1:{server.server_port}{binding.path}"
        provider = {"gpt-6.2-sol": "openai", "deepseek-flash": "deepseek", "glm-5.4": "anthropic"}[binding.model]
        cli = [str(binary), "--workspace", str(repo), "--data-dir", str(root / "state")]
        env = {"PATH": "/usr/bin:/bin", "HOME": str(root), "NO_PROXY": "127.0.0.1",
               "JIGUANG_TEST_API_KEY": "local-fixture", "GIT_CONFIG_NOSYSTEM": "1",
               "GIT_CONFIG_GLOBAL": "/dev/null"}
        options = ["--provider", provider, "--model", binding.model, "--endpoint", endpoint,
                   "--api-key-env", "JIGUANG_TEST_API_KEY", "--profile", "baseline-v4",
                   "--protocol", "responses" if binding.responses else "messages",
                   "--context-window-tokens", "64000", "--max-output-tokens", "1024",
                   "--max-tokens", "150000", "--max-steps", "1000", "--timeout", "60"]
        if meter.thinking_mode(binding) == "enabled":
            options.extend(("--thinking", "enabled"))

        def answer(number, calls, payload):
            blocks = [{"type": "tool_use", "name": name, "input": args, "id": f"c1-{number}-{i}"}
                      for i, (name, args) in enumerate(calls)] or [{"type": "text", "text": json.dumps({
                          "outcome": "finish", "message": "The syntax and behavior checks passed.",
                      })}]
            return wire.recorded_reply(binding, blocks, number, {
                "input_tokens": len(payload) // 4, "output_tokens": 40,
            }, meter.thinking_mode(binding) == "enabled")

        def turn(index, calls=None, *, interrupt=None, reject=False):
            def respond(payload):
                (root / f"request-{index}.json").write_bytes(payload)
                wire.inspect_native_history(json.loads(payload), binding)
                if interrupt is not None:
                    interrupt.kill()
                    assert interrupt.wait(timeout=10) == -signal.SIGKILL
                    return None
                return context_rejection(binding) if reject else (200, answer(index, calls(payload), payload))

            server.request_body = None
            server.respond = respond
            server.handle_request()
            assert server.request_body, (binding.model, index)
            return server.request_body

        def process(action):
            with (root / f"{action}.log").open("wb") as log:
                args = ["--task-file", str(task_path), *options] if action == "run" else []
                return subprocess.Popen([*cli, action, *args], env=env, stdout=log, stderr=log)

        with process("run") as first:
            try:
                turn(1, lambda _: reads(repo, [(TARGET, ANCHOR.strip())]))
                turn(2, lambda payload: [("submit_solution", proposal(SimpleNamespace(events=ledger()), task, payload))])
                turn(3, lambda _: [edit(repo, ANCHOR, PARTIAL + ANCHOR)])
                rejected = turn(4, reject=True) if reject_context else None
                interrupted_attempt = 5 if reject_context else 4
                dangling = turn(interrupted_attempt, interrupt=first)
                before = ledger(True)
                assert before[-1]["kind"] == "model_started", before[-1]
                assert FAILURE.encode() in dangling
                if rejected:
                    assert len(dangling) < len(rejected)
            finally:
                if first.poll() is None:
                    first.kill()

        failure_id, failure_proof = failed_check(before)
        target = repo / TARGET
        partial = target.read_bytes()
        partial_sha = api.digest(partial)
        old_projection = repair_projection(dangling, binding) if require_stable_prefix else None

        def repair(payload):
            assert FAILURE.encode() in payload
            assert partial_sha.encode() in payload, "Resume did not expose the current file SHA."
            assert f"Current step {STEP}".encode() in payload and b"Problem contract:" in payload
            assert failure_id.encode() in payload
            if rejected:
                assert len(payload) < len(rejected), "Resume resent an oversized repair."
            return [edit(repo, PARTIAL + ANCHOR, CORRECT + ANCHOR)]

        def observe_changed(payload):
            assert partial_sha.encode() not in payload, "A stale edit was presented as current source."
            assert failure_id.encode() not in payload
            current_id, proof = failed_check(ledger())
            assert proof["before"] != failure_proof["before"]
            assert current_id.encode() in payload and FAILURE.encode() in payload
            if old_projection:
                contract, _state, _encoded = repair_projection(payload, binding)
                assert contract["task"] == old_projection[0]["task"]
                assert UPDATED_PROJECT_RULE in contract["project_instructions"]
                assert contract != old_projection[0]
            return [("request_input", {"message": "The changed workspace needs a fresh repair."})]

        external = partial + b"\n# Change from outside Jiguang.\n"
        if external_edit:
            target.write_bytes(external)
            if require_stable_prefix:
                (repo / "AGENTS.md").write_text(UPDATED_PROJECT_RULE + "\n")
        with process("resume") as second:
            try:
                resumed_request = turn(interrupted_attempt + 1, observe_changed if external_edit else repair)
                if not external_edit:
                    turn(interrupted_attempt + 2, lambda _: [])
                assert second.wait(timeout=10) == int(external_edit), (root / "resume.log").read_text()
            finally:
                if second.poll() is None:
                    second.kill()

    events = ledger(True)
    after = events[len(before):]
    assert events[:len(before)] == before
    lost, restarted = after[:2]
    reservation = before[-1]["token_reservation"]
    assert lost["kind"] == "run_settled" and lost["report"]["outcome"] == "interrupted"
    assert lost["report"]["workspace_snapshot"] is None
    rejected_unmeasured = reject_context and not binding.responses
    assert lost["report"]["unmeasured_requests"] == 1 + rejected_unmeasured
    held = reservation["input"]["tokens"] + reservation["output_tokens"]
    if rejected_unmeasured:
        previous_reservation = [row for row in before if row["kind"] == "model_started"][-2]["token_reservation"]
        held += previous_reservation["input"]["tokens"] + previous_reservation["output_tokens"]
    assert lost["report"]["estimated_tokens"] == held
    if rejected:
        rejected_receipt = next(row for row in reversed(before) if row["kind"] == "model_finished")
        assert rejected_receipt["error"]["kind"] == "context_limit"
        assert (rejected_receipt["usage"] is None) == rejected_unmeasured
    assert restarted["kind"] == "run_started"
    assert restarted["run"]["resumed_from"] == lost["run_id"]
    assert restarted["run"]["granted_commands"] == []
    assert (restarted["run"]["baseline"] != failure_proof["before"]) == external_edit
    groups = list(finished(SimpleNamespace(events=events)))
    plans = [r for i, r in groups if i["call"]["tool"] == "plan_change"]
    writes = [r for i, r in groups if i["call"]["tool"] == "apply_patch"]
    assert len(plans) == 1 and plans[0]["status"] == "ok"
    assert len(writes) == (1 if external_edit else 2) and all(r["status"] == "ok" for r in writes)
    checks = [(i["call"]["criterion_id"], r["verification_evidence"]["exit_code"],
               r["verification_evidence"]["before"]["fingerprint"])
              for i, r in groups if i["call"]["tool"] == "verify"]
    assert [(name, code) for name, code, _ in checks] == [
        (SYNTAX, 0), (CHECK, 1), (SYNTAX, 0), (CHECK, int(external_edit)),
    ], checks
    assert checks[0][2] == checks[1][2] != checks[2][2] == checks[3][2]
    report = events[-1]["report"]
    assert report["outcome"] == ("needs_input" if external_edit else "completed")
    assert report["workspace_snapshot"]["fingerprint"] == checks[-1][2]
    if external_edit:
        assert target.read_bytes() == external
    stable_prefix = None
    if old_projection and not external_edit:
        _, old_state, old_contract_bytes = old_projection
        _, new_state, new_contract_bytes = repair_projection(resumed_request, binding)
        assert old_contract_bytes == new_contract_bytes
        assert old_state["workspace"] == new_state["workspace"]
        assert old_state["baseline"] != new_state["baseline"]
        assert old_state["remaining_tool_calls"] != new_state["remaining_tool_calls"]
        assert old_state["failed_registered_checks"] == new_state["failed_registered_checks"]
        stable_prefix = {
            "matching_contract_bytes": len(old_contract_bytes),
            "contract_sha256": api.digest(old_contract_bytes),
            "changed_state_fields": sorted(key for key in old_state if old_state[key] != new_state.get(key)),
        }
    patch = judge.capture_patch(repo, "C1")
    (root / "candidate.patch").write_bytes(patch)
    return {
        "model": binding.model, "external_edit": external_edit, "outcome": report["outcome"],
        "checks": checks, "writes": len(writes), "solution_dispatches": len(plans),
        "model_transports": sum(event["kind"] == "model_started" for event in events),
        "completed_receipts": sum(event["kind"] == "model_finished" for event in events),
        "interrupted_unmeasured_tokens": lost["report"]["estimated_tokens"],
        "patch_sha256": api.digest(patch),
        "stable_repair_prefix": stable_prefix,
        "context_recovery_wire_bytes": {
            "rejected": len(rejected), "interrupted_retry": len(dangling), "resumed": len(resumed_request),
        } if rejected else None,
    }, patch


def failed_check(events):
    return next(
        (intent["execution_id"], result["verification_evidence"])
        for intent, result in reversed(list(finished(SimpleNamespace(events=events))))
        if intent["call"] == {"tool": "verify", "criterion_id": CHECK} and result["status"] == "error"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "binary", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--model", choices=wire.MODELS)
    parser.add_argument("--reject-context-before-interrupt", action="store_true")
    parser.add_argument("--require-stable-repair-prefix", action="store_true")
    args = parser.parse_args()
    binary, out = args.binary.resolve(strict=True), args.output.resolve()
    config, case = frozen_case(args.freeze)
    if out.parent != judge.setup_from(config)["private_root"].resolve():
        parser.error("Use a new directory under the frozen private root.")
    os.umask(0o077)
    out.mkdir(mode=0o700)
    bindings = [wire.MODELS[args.model]] if args.model else api.BINDINGS
    rows, patches = [], {}
    for binding in bindings:
        for external in (False, True):
            name = f"{binding.model}-external" if external else binding.model
            row, patch = exercise(
                binary, case, out / name, binding, external_edit=external,
                reject_context=args.reject_context_before_interrupt,
                require_stable_prefix=args.require_stable_repair_prefix,
            )
            print(name, row["outcome"], row["patch_sha256"], flush=True)
            rows.append(row)
            if not external:
                patches[row["patch_sha256"]] = patch
    assert len(patches) == 1, "All resumed models must submit the same patch."
    patch, = patches.values()
    grade = judge.grade("C1", config, out / "judge", patch)
    api.save_json(out / "summary.json", {
        "models": rows, "grade": grade, "binary_sha256": api.digest(binary.read_bytes()),
        "freeze_sha256": api.digest(args.freeze.read_bytes()), "paid_api_calls": 0,
    })
    assert grade["passed"], grade


if __name__ == "__main__":
    main()
