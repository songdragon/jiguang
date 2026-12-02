"""Check that genuinely new observations still support automatic continuation."""

from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread


def tool(name, **arguments):
    return {"type": "function_call", "status": "completed", "name": name,
            "arguments": json.dumps(arguments)}


def check(binary, root, label, actions, runs, expect_success, files):
    repo = root / label
    repo.mkdir()
    subprocess.run(["git", "init", "-q", "--template=", repo], check=True)
    for path, content in files.items():
        (repo / path).write_text(content)
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            index = len(requests)
            requests.append(self.path)
            output = actions[index] if index < len(actions) else actions[-1]
            if output["type"] == "function_call":
                output = {**output, "id": f"fc_{index}", "call_id": f"call_{index}"}
            event = {"type": "response.completed", "response": {"status": "completed", "output": [output]}}
            body = f"data: {json.dumps(event)}\n\n".encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    env = {key: os.environ[key] for key in ("PATH", "HOME", "TMPDIR", "LANG") if key in os.environ}
    env["JG_PROGRESS_TEST_KEY"] = "loopback-fixture-only"
    common = [str(binary), "--workspace", str(repo), "--data-dir", str(root / f"{label}-state")]
    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            result = subprocess.run(
                [*common, "run", "Exercise new and repeated tool observations",
                 "--model", "progress-fixture", "--endpoint", f"http://127.0.0.1:{server.server_port}/responses",
                 "--verify", '["true"]', "--max-steps", "1", "--max-runs", "5",
                 "--api-key-env", "JG_PROGRESS_TEST_KEY"],
                env=env, capture_output=True, text=True, timeout=35,
            )
        finally:
            server.shutdown()
            thread.join(timeout=5)
    assert (result.returncode == 0) == expect_success, result.stdout + result.stderr
    assert len(requests) == runs, (label, runs, len(requests), result.stdout, result.stderr)
    print(f"PASS {label}: {runs} Run(s)")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    read_a = tool("read_file", path="a.txt", start_line=None, end_line=None)
    read_b = tool("read_file", path="b.txt", start_line=None, end_line=None)
    verify = tool("verify", criterion_id="check-1")
    finish = {"type": "message", "content": [{"type": "output_text", "text": "Checked."}]}
    new_file = tool("write_file", path="new.txt", contents="new\n", expected_sha256=None)
    with tempfile.TemporaryDirectory(prefix="jg-ordered-") as scratch:
        root = Path(scratch)
        check(binary, root, "non-adjacent-duplicate", [read_a, read_b, read_a], 3, False,
              {"a.txt": "a\n", "b.txt": "b\n"})
        check(binary, root, "new-read-and-new-write", [read_a, new_file, read_b, verify, finish], 5, True,
              {"a.txt": "a\n", "b.txt": "b\n"})
