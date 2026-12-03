#!/usr/bin/env python3
"""Compare wire size after a simulated Responses context-window rejection."""

import argparse
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import subprocess
from threading import Thread


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.sizes.append(len(raw))
        attempt = len(self.server.sizes)
        if attempt == 1:
            self.reply({"type": "response.completed", "response": {"status": "completed", "output": [
                {"type": "function_call", "status": "completed", "name": "read_file", "call_id": "fixture-read",
                 "arguments": json.dumps({"path": "logic.rs", "start_line": 1, "end_line": 180})},
            ]}})
        elif attempt == 2 or len(raw) >= self.server.sizes[1]:
            self.reply({"type": "response.failed", "response": {"status": "failed", "error": {
                "code": "context_length_exceeded", "message": "Fixture context rejected."}}})
        else:
            self.reply({"type": "response.completed", "response": {"status": "completed", "output": [
                {"type": "function_call", "status": "completed", "name": "request_input", "call_id": "fixture-stop",
                 "arguments": json.dumps({"message": "Shorter request received."})},
            ]}})

    def reply(self, event):
        body = f"data: {json.dumps(event)}\n\n".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def trial(binary, root):
    repo = root / "repo"
    repo.mkdir(parents=True)
    code = "fn answer() -> u8 { 3 }\n" + "".join(
        f"// Retained source line {i:03} " + "padding text from a read-only fixture " * 3 + "\n"
        for i in range(180)
    )
    (repo / "logic.rs").write_text(code)
    for command in (["init", "-q"], ["add", "logic.rs"],
                    ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
                     "-c", "core.hooksPath=/dev/null", "commit", "-qm", "Fixture"]):
        subprocess.run(["git", *command], cwd=repo, check=True)
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG149_REPLAY_KEY"] = "loopback"
    cli = [binary, "--workspace", repo, "--data-dir", root / "state"]
    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        server.sizes = []
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            with (root / "run.log").open("x") as log:
                result = subprocess.run(
                    [*cli, "run", "Inspect the existing implementation in `logic.rs`.",
                     "--accept", json.dumps({"id": "guard", "requirement": "Run the read-only check.", "argv": ["true"]}),
                     "--provider", "openai", "--model", "fixture", "--profile", "baseline",
                     "--endpoint", f"http://127.0.0.1:{server.server_port}/responses",
                     "--api-key-env", "JG149_REPLAY_KEY", "--max-steps", "3", "--max-runs", "1",
                     "--max-input-bytes", "96000", "--max-tokens", "120000", "--max-output-tokens", "1500"],
                    cwd=repo, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=30,
                )
        finally:
            server.shutdown()
            worker.join()
    assert result.returncode == 1, (root / "run.log").read_text()
    report = json.loads(subprocess.check_output([*cli, "status", "--json"], cwd=repo, env=env))["report"]
    events = [json.loads(line) for line in subprocess.check_output([*cli, "status", "--events"], cwd=repo, env=env).splitlines()]
    started = [row for row in events if row["kind"] == "model_started"]
    assert [row["input_bytes"] for row in started] == server.sizes
    assert not subprocess.check_output(["git", "status", "--porcelain"], cwd=repo)
    return dict(binary_sha256=sha256(binary.read_bytes()).hexdigest(), bytes=server.sizes,
                reservations=[row["token_reservation"] for row in started],
                failures=[row["error"]["kind"] for row in events if row["kind"] == "model_finished" and row["error"]],
                outcome=report["outcome"], message=report["message"], known_tokens=report["known_tokens"],
                estimated_tokens=report["estimated_tokens"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    report = {name: trial(binary, args.out / name)
              for name, binary in (("baseline", args.baseline), ("candidate", args.candidate))}
    print(json.dumps(report, indent=2), flush=True)
    before, after = report.values()
    assert before["bytes"][1:] == after["bytes"][1:2] * 2
    assert after["bytes"][2] <= after["bytes"][1] * 3 // 4
    assert before["failures"] == ["context_limit", "context_limit"] and before["outcome"] == "blocked"
    assert after["failures"] == ["context_limit"] and after["outcome"] == "needs_input"
    assert before["known_tokens"] == after["known_tokens"] == 0


if __name__ == "__main__":
    main()
