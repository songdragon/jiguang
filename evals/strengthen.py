"""Exercise proposal billing and exact Rust mutation replay. Loopback only."""
import json
import os
import subprocess
import tempfile
import threading
from http.server import HTTPServer
from pathlib import Path

from workbench import BINARY, FLASH, GLM, HOST, Messages, reply


class Proposals(Messages):
    def do_POST(self):
        assert self.path == "/v1/messages"
        assert not self.headers.get("X-Api-Key") and not self.headers.get("Authorization")
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests = self.server.requests
        requests.append(body)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        if getattr(self.server, "invalidate", None):
            self.server.invalidate()
            case = dict(call="bound", args=[1], expect=True)
            self.wfile.write(reply(False).replace(b'"Done."', json.dumps(json.dumps(case)).encode()))
            return
        if len(requests) > 3:
            return  # Drop the receipt.
        # First try misses. Only a request carrying that diagnostic gets the boundary.
        missed = "Both versions still passed" in json.dumps(body)
        x = 1 if missed or len(requests) == 3 else 3
        case = dict(call="bound", args=[x], expect=True)
        self.wfile.write(reply(False).replace(b'"Done."', json.dumps(json.dumps(case)).encode()))


def evaluate(base, stub):
    repo = base / "repo"
    (repo / "src").mkdir(parents=True)
    env = {k: os.environ[k] for k in ("PATH", "HOME", "USER", "TMPDIR", "LANG",
                                      "CARGO_HOME", "RUSTUP_HOME") if k in os.environ}
    env["JIGUANG_DATA_DIR"] = str(base / "state")
    subprocess.run(["git", "init", "--template=", "-q"], cwd=repo, env=env, check=True)
    (repo / "Cargo.toml").write_text("[package]\nname='demo'\nversion='0.1.0'\nedition='2021'\n")
    (repo / "Cargo.lock").write_text("version=4\n[[package]]\nname='demo'\nversion='0.1.0'\n")
    # Test comes *before* production. Inserting lines shifts the anchor.
    source = "#[test] fn edge() { assert!(bound(2)); }\npub fn bound(x:i32)->bool { x>=1 }\n"
    (repo / "src/lib.rs").write_text(source)
    policy = repo / "policy.md"
    policy.write_text("Private reference only.\n| x | expect |\n| --- | --- |\n| 1 | true |\n")
    check = dict(id="edge", requirement="Check the lower bound", decision="Acceptance: bound(3) == true",
                 references=["policy.md"],
                 paths=["src/lib.rs"], cargo_test="edge",
                 argv="cargo test --offline --locked -p demo --lib edge -- --exact".split())
    spec = base / "project.json"
    spec.write_text(json.dumps(dict(version=1, objective="Bounds", behaviors=[check])))

    def project(*args, status=0):
        result = subprocess.run([BINARY, "project", *args], env=env, cwd=repo,
                                capture_output=True, text=True, timeout=60)
        assert result.returncode == status, (args, result.stdout, result.stderr)
        return result.stdout

    def enable(model, limit=1_000_000_000):
        rates = base / "rates.json"
        rates.write_text(json.dumps(dict(currency="USD", limit_nanos=limit, input_nanos=3,
                                         cached_nanos=1, output_nanos=5)))
        project("engine", "enable", "--provider", model[0], "--model", model[1],
                "--endpoint", f"http://{HOST}:{stub.server_port}/v1/messages",
                "--protocol", "messages", "--max-steps", "3", "--pricing", rates)

    project("register", spec)
    project("coverage", "edge")
    plan = json.loads(project("mutate", "edge"))
    site = next(s["id"] for s in plan["sites"] if s["before"] == ">=")
    old = json.loads(project("mutate", "edge", "--run", site, status=1))
    assert old["results"][site]["verdict"] == "survived"
    cmd = ("strengthen", "edge", site)
    review = json.loads(project("contracts", "edge", site))
    token, = [f["id"] for f in review["contract"]["facts"] if f["source"] == "policy.md"]
    project("contracts", "edge", site, "--confirm", token)
    enable(FLASH, 1)
    project(*cmd, status=2)
    assert not stub.requests
    enable(FLASH)
    run = json.loads(project(*cmd))
    assert [a["trial"]["verdict"] for a in run["attempts"]] == ["survived", "killed"]
    assert not run["applied"] and len(stub.requests) == 2
    assert "Both versions still passed" in json.dumps(stub.requests[1])
    enable(GLM)
    run = json.loads(project(*cmd))
    assert run["attempts"][0]["trial"]["verdict"] == "killed" and not run["applied"]
    assert all(not r.get("tools") and "x>=1" in json.dumps(r) for r in stub.requests)
    assert [r["model"] for r in stub.requests] == [FLASH[1], FLASH[1], GLM[1]]
    bill = json.loads(project("engine", "billing"))
    assert not bill["pending"] and bill["currencies"][0]["settled_nanos"] == 3 * 29
    # Simulate external edits in the response window. Do not allow an
    # earlier positive decision to overwrite any such change.
    confirmations, = (base / "state").glob("*/contracts-v1.json")
    for path, replacement in [(policy, "Changed policy"), (repo / "src/lib.rs", source + "// external edit\n"),
                              (confirmations, "[]")]:
        previous = path.read_text()
        stub.invalidate = lambda: path.write_text(replacement)
        project(*cmd, "--apply", status=2)
        assert path.read_text() == replacement
        path.write_text(previous)
        assert (repo / "src/lib.rs").read_text() == source
    stub.invalidate = None
    assert len(stub.requests) == 6
    assert all("Private reference only" not in json.dumps(req) for req in stub.requests)
    project(*cmd, "--apply", status=2)
    pending = json.loads(project("engine", "billing"))
    assert len(pending["pending"]) == 1
    enable(FLASH)
    project(*cmd, "--apply", status=2)
    assert len(stub.requests) == 7 and json.loads(project("engine", "billing")) == pending
    assert (repo / "src/lib.rs").read_text() == source
    assert json.loads(project("history")) == []
    return dict(simulated_requests=7, measured=6, stale_inputs_blocked=3, missing_receipts=1, blocked_retries=1,
                same_file=True, changed_files=0, external_requests=0)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with Python assertions enabled")
    with tempfile.TemporaryDirectory() as root, HTTPServer((HOST, 0), Proposals) as server:
        server.requests = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            print(json.dumps(evaluate(Path(root), server), indent=2))
        finally:
            server.shutdown()
