"""Exercise the combined binary and two local Messages bindings. No provider accounts."""
import http.client
import json
import os
import socket
import subprocess
import tempfile
import threading
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

HOST = "127.0.0.1"
BINARY = Path(__file__).resolve().parents[1] / "target/debug/jiguang"
FLASH = ("deepseek", "deepseek-v4-flash")
GLM = ("bigmodel", "glm-5.4")


def reply(verify):
    usage = dict(input_tokens=3, cache_read_input_tokens=4, cache_creation_input_tokens=2, output_tokens=1)
    if verify:
        block = dict(type="tool_use", id="verify_actual", name="verify", input={})
        delta = dict(type="input_json_delta", partial_json=json.dumps(dict(criterion_id="entry")))
    else:
        block = dict(type="text", text="")
        delta = dict(type="text_delta", text="Done.")
    events = [
        dict(type="message_start", message=dict(role="assistant", content=[], usage=usage)),
        dict(type="content_block_start", index=0, content_block=block),
        dict(type="content_block_delta", index=0, delta=delta),
        dict(type="content_block_stop", index=0),
        dict(type="message_delta", delta=dict(stop_reason="tool_use" if verify else "end_turn"),
             usage=dict(output_tokens=2)),
        dict(type="message_stop"),
    ]
    return "".join(f"event: {v['type']}\r\ndata: {json.dumps(v)}\r\n\r\n" for v in events).encode()


class Messages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        assert self.path == "/v1/messages"
        assert not self.headers.get("X-Api-Key") and not self.headers.get("Authorization")
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append(body)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        index = len(self.server.requests)
        # Two verify/finish pairs, then an interrupted response with no receipt.
        if index <= 4:
            self.wfile.write(reply(index in (1, 3)))


@contextmanager
def daemon(repo, env):
    proc = subprocess.Popen([BINARY, "daemon"], cwd=repo, env=env, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL)
    port = int(env["JIGUANG_WORKBENCH_PORT"])
    try:
        for _ in range(100):
            if proc.poll() is not None:
                raise RuntimeError("Workbench daemon stopped before the test")
            try:
                with socket.create_connection((HOST, port), timeout=0.25):
                    break
            except OSError:
                time.sleep(0.05)
        else:
            raise TimeoutError("Workbench failed to listen")
        yield port
    finally:
        proc.terminate()
        proc.wait(timeout=5)


def post(port, path, body, expected=200):
    conn = http.client.HTTPConnection(HOST, port, timeout=30)
    try:
        conn.request("POST", path, json.dumps(body), {"Content-Type": "application/json"})
        response = conn.getresponse()
        data = json.load(response)
        assert response.status == expected, (response.status, data.get("error"))
        return data
    finally:
        conn.close()


def exercise_ask(base, env, spec):
    """Authorize two different roots so the wrong destination would succeed, too."""
    daemon_root = base / "daemon-root"
    client_root = base / "client-root"
    script = base / "fake.json"

    def invoke(root, *args, code=0):
        command = subprocess.run([BINARY, *args], cwd=root, env=env, timeout=30, capture_output=True)
        assert command.returncode == code, (command.returncode, command.stdout, command.stderr)
        return command.stdout

    def enable(root, steps):
        invoke(root, "project", "engine", "enable", "--fake-script", script, "--max-steps", str(steps))

    write = dict(action="tool", call=dict(tool="write_file", path="entry", expected_sha256=None,
                                          contents="wired\n"))
    finish = dict(action="finish", message="Done.")
    script.write_text(json.dumps([write, finish, finish]))
    for root in (daemon_root, client_root):
        root.mkdir()
        subprocess.run(["git", "init", "--template=", "-q"], cwd=root, env=env, check=True)
        invoke(root, "project", "register", spec)
        enable(root, 8)

    ask = ("workbench", "ask", "--provider", "jiguang", "/work entry wire the entry")
    with daemon(daemon_root, env):
        summary = json.loads(invoke(client_root, *ask))
        assert summary["turn_status"] == "completed"
        assert not (daemon_root / "entry").exists()
        assert (client_root / "entry").read_text() == "wired\n"
        assert json.loads(invoke(client_root, "project", "gate"))["passed"]
        script.write_text(json.dumps([dict(action="needs_input", message="Pause before the edit.")]))
        failed = json.loads(invoke(client_root, *ask, code=1))
        assert failed["turn_status"] == "failed"
    status = json.loads(invoke(client_root, "status", "--json"))
    task = status["task"]["id"]
    assert task.startswith("evt_") and status["outcome"] == "needs_input"
    enable(client_root, 1)
    write["call"]["path"] = "forbidden-second-step"
    script.write_text(json.dumps([dict(action="tool", call=dict(tool="read_file", path="entry")),
                                  write, finish]))
    invoke(client_root, "resume", task, "--max-steps", "100", code=1)
    result = json.loads(invoke(client_root, "status", task, "--json"))
    assert result["outcome"] == "budget_exhausted" and result["report"]["steps"] == 1, result
    assert not (client_root / "forbidden-second-step").exists()


def evaluate(base, stub):
    repo = base / "fixture"
    repo.mkdir()
    env = {k: os.environ[k] for k in ("PATH", "USER", "TMPDIR", "LANG") if k in os.environ}
    with socket.socket() as sock:
        sock.bind((HOST, 0))
        env["JIGUANG_WORKBENCH_PORT"] = str(sock.getsockname()[1])
    env.update(HOME=str(base), JIGUANG_DATA_DIR=str(base / "state"))
    subprocess.run(["git", "init", "--template=", "-q"], cwd=repo, env=env, check=True)
    (repo / "entry").write_text("wired\n")
    spec = base / "project.json"
    check = dict(id="entry", requirement="CLI wired", decision="check the actual entry",
                 paths=["entry"], argv=["/usr/bin/grep", "-qx", "wired", "entry"])
    spec.write_text(json.dumps(dict(version=1, objective="Entry", behaviors=[check])))

    def project(*args):
        return subprocess.check_output([BINARY, "project", *args], cwd=repo, env=env, timeout=30)

    def enable(binding, limit=1_000_000_000):
        rates = base / "rates.json"
        rates.write_text(json.dumps(dict(currency="USD", limit_nanos=limit, input_nanos=3,
                                         cached_nanos=1, output_nanos=5)))
        project("engine", "enable", "--provider", binding[0], "--model", binding[1],
                "--endpoint", f"http://{HOST}:{stub.server_port}/v1/messages",
                "--protocol", "messages", "--max-steps", "5", "--pricing", rates)

    exercise_ask(base, env, spec)
    project("register", spec)
    with daemon(repo, env) as port:
        wid = post(port, "/workspaces", dict(path=str(repo)))["workspace"]["id"]
        sid = post(port, "/sessions", dict(workspace_id=wid, objective="Keep CLI",
                                           provider_id="jiguang"))["session"]["id"]
        path = f"/sessions/{sid}/prompt"
        for binding, goal in [(FLASH, "keep-rule-731"), (GLM, "check again")]:
            enable(binding)
            before = len(stub.requests)
            result = post(port, path, dict(provider_id="jiguang", prompt="/work entry " + goal))
            assert result["turn_status"] == "completed" and result["session_id"] == sid
            assert result["project_checks"]["review"]["status"] == "ready_for_review"
            assert [r["model"] for r in stub.requests[before:]] == [binding[1]] * 2
            assert "keep-rule-731" in json.dumps(stub.requests[before])
        assert json.loads(project("gate"))["passed"]
        bill = json.loads(project("engine", "billing"))
        assert not bill["pending"] and bill["currencies"][0]["settled_nanos"] == 4 * 29
        assert len(json.loads(project("history"))) == 2
        request = dict(provider_id="jiguang", prompt="/work entry check budget")
        enable(FLASH, 1)
        assert "balance" in post(port, path, request, 500)["stderr"]
        assert len(stub.requests) == 4
        enable(GLM)
        assert "usage receipt" in post(port, path, request, 500)["stderr"]
        pending = json.loads(project("engine", "billing"))
        assert len(pending["pending"]) == 1
    with daemon(repo, env) as port:
        enable(FLASH)
        assert "outstanding" in post(port, path, request, 500)["stderr"]
        assert json.loads(project("engine", "billing")) == pending
        assert len(stub.requests) == 5 and len(json.loads(project("history"))) == 2
    return dict(cross_root_write="client_only", resumed_steps=1, failed_ask_exit=1,
                models=[FLASH[1], GLM[1]], verified_turns=2, simulated_requests=5,
                missing_receipts=1, extra_requests_after_restart=0, external_requests=0)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with Python assertions enabled")
    with tempfile.TemporaryDirectory() as root, HTTPServer((HOST, 0), Messages) as server:
        server.requests = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            print(json.dumps(evaluate(Path(root), server), indent=2))
        finally:
            server.shutdown()
