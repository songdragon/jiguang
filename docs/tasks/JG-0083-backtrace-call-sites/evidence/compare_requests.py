#!/usr/bin/env python3
"""Compare request projections of one frozen, real Rust test failure without a model."""
import argparse
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
from threading import Thread

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PREVIOUS = TASKS / "JG-0082-fixture-contract-projection" / "evidence"
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(TASKS / "JG-0075-early-registered-regression" / "evidence"))
from replay import prepare, regression, turn


def responses_fixture() -> tuple[HTTPServer, list[bytes]]:
    requests = []

    class Capture(BaseHTTPRequestHandler):
        def do_POST(self):
            requests.append(self.rfile.read(int(self.headers["Content-Length"])))
            self.send_response(400)
            self.end_headers()
            self.wfile.write(b'{"error":{"message":"Offline request capture complete"}}')

        def log_message(self, *_):
            pass

    return HTTPServer(("127.0.0.1", 0), Capture), requests


def event_rows(prefix: list) -> Iterator[dict]:
    text = subprocess.check_output([*prefix, "status", "--events"], text=True, timeout=15)
    return map(json.loads, text.splitlines())


def run_case(binary: Path, case: Path, budget: int, distant: bool) -> dict:
    prepare("events", case)
    workspace = case / "workspace"
    patch = (HERE if distant else PREVIOUS) / "openai-events-resume.diff"
    subprocess.run(["git", "apply", patch], cwd=workspace, check=True)
    check = regression("events", case)
    check["argv"] = ["env", "RUST_BACKTRACE=1", *check["argv"]]
    target = workspace / check["after_write"]
    contents = target.read_text()
    target.unlink()
    script = case / "seed.json"
    script.write_text(json.dumps([
        turn("write_file", path=check["after_write"], contents=contents, expected_sha256=None),
        {"action": "needs_input", "message": "Replay the previous real regression failure."},
    ]))
    prefix = [binary, "--workspace", workspace, "--data-dir", case / "state"]
    seeded = subprocess.run([*prefix, "run", (case / "task.txt").read_text(), "--accept",
                             json.dumps(check), "--fake-script", script],
                            cwd=workspace, capture_output=True, text=True, timeout=240)
    assert seeded.returncode == 1, seeded.stderr
    log = next(event["result"]["output"] for event in event_rows(prefix)
               if event.get("result", {}).get("verification_evidence", {}).get("criterion_id") == "regression")
    frames = ("39:5", "54:5", "125:18") if distant else ("99:5", "83:9", "130:34")
    for fact in ("This workspace has no tasks", *(f"event_pages.rs:{frame}" for frame in frames)):
        assert fact in log, fact

    server, captured = responses_fixture()
    thread = Thread(target=server.serve_forever)
    thread.start()
    try:
        endpoint = f"http://127.0.0.1:{server.server_port}/responses"
        output = subprocess.run([*prefix, "resume", "--model", "gpt-6.2-sol", "--profile",
                                 "openai-responses-v2", "--endpoint", endpoint,
                                 "--api-key-env", "JIGUANG_LOCAL_KEY", "--max-tokens", str(budget),
                                 "--max-output-tokens", "6000", "--max-steps", "1"], cwd=workspace,
                                env={**os.environ, "JIGUANG_LOCAL_KEY": "fixture-only"},
                                capture_output=True, text=True, timeout=45)
    finally:
        server.shutdown()
        thread.join()
        server.server_close()
    (case / "capture.log").write_text(output.stdout + output.stderr)
    assert len(captured) == 1, output.stdout + output.stderr
    raw, = captured
    (case / "request.json").write_bytes(raw)
    request = json.loads(raw)
    tools = [tool["name"] for tool in request["tools"]]
    assert tools == ["edit_file"], tools
    text = "\n".join(row["content"] for row in request["input"] if isinstance(row.get("content"), str))
    facts = {
        "diagnostic": "exit status: 2" in text,
        "assertion": "output.status.success()" in text,
        "cli_call": ('.args(["status", "--events"])' if distant else '.arg("status")') in text,
        "fixture_call": ("let ledger = events(&workspace, &home, &[]);" if distant else
                         "let first_events = workspace.events(&[]);") in text,
        "separated_ranges": "[Separate source range]" in text,
    }
    if distant:
        facts["stderr_detail"] = "This workspace has no tasks" in text
        facts["run_arguments"] = '.args([\n            "run",' in text and '"--fake-script",' in text
    assert facts["diagnostic"] and facts["assertion"], facts
    return {"budget": budget, "request_bytes": len(raw), "output_tokens": request["max_output_tokens"],
            "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "tools": tools, "facts": facts}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--control", required=True, type=Path)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--max-tokens", default=9344, type=int)
    parser.add_argument("--distant", action="store_true", help="Replay the follow-up failure with a remote call site in the same file.")
    args = parser.parse_args()
    root = args.out.resolve()
    root.mkdir(mode=0o700)
    with ThreadPoolExecutor() as pool:
        old = pool.submit(run_case, args.control.resolve(), root / "left", args.max_tokens, args.distant)
        new = pool.submit(run_case, args.candidate.resolve(), root / "rght", args.max_tokens, args.distant)
        report = {"control": old.result(), "candidate": new.result()}
    missing = ("fixture_call", "stderr_detail", "run_arguments") if args.distant else (
        "cli_call", "fixture_call", "separated_ranges")
    assert all(not report["control"]["facts"][fact] for fact in missing), report
    assert all(report["candidate"]["facts"][fact] for fact in missing), report
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
