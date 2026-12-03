#!/usr/bin/env python3
"""Run a local Messages relay while recording only SSE metadata."""

import argparse
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import subprocess
from threading import Thread
from urllib.error import HTTPError
from urllib.request import Request, urlopen

ENDPOINT = "https://open.bigmodel.cn/api/anthropic/v1/messages"


class Relay(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path != "/messages":
            self.send_error(404)
            return
        data = self.rfile.read(int(self.headers["Content-Length"]))
        request_body = json.loads(data)
        if request_body.get("model") != "glm-5.4" or request_body.get("stream") is not True:
            self.send_error(400)
            return
        record = {
            "input_bytes": len(data),
            "requested_thinking": request_body.get("thinking"),
            "max_output_tokens": request_body["max_tokens"],
            "blocks": [],
        }
        self.server.observed.append(record)
        outgoing = Request(ENDPOINT, method="POST", data=data, headers={
            "content-type": "application/json",
            "accept": "text/event-stream",
            "anthropic-version": "2023-06-01",
            "x-api-key": self.server.key,
        })
        try:
            with urlopen(outgoing, timeout=50) as upstream:
                record["http_status"] = upstream.status
                self.send_response(upstream.status)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                connected = True
                for line in upstream:
                    self.observe(record, line)
                    if connected:
                        try:
                            self.wfile.write(line)
                            self.wfile.flush()
                        except (BrokenPipeError, ConnectionResetError):
                            connected = False
        except HTTPError as error:
            record["http_status"] = error.code
            body = error.read(16 * 1024)
            self.send_response(error.code)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)

    def observe(self, record, line):
        if not line.startswith(b"data:"):
            return
        event = json.loads(line[5:].strip())
        kind = event.get("type")
        if kind == "content_block_start":
            block = event["content_block"]
            record["blocks"].append({
                "type": block["type"],
                "index": event["index"],
                "signature_present": bool(block.get("signature")),
                "delta_types": [],
            })
        elif kind == "content_block_delta":
            block = next(block for block in record["blocks"] if block["index"] == event["index"])
            delta = event["delta"]
            if delta["type"] not in block["delta_types"]:
                block["delta_types"].append(delta["type"])
            if delta["type"] == "signature_delta" and delta.get("signature"):
                block["signature_present"] = True
        elif kind == "message_start":
            record["usage"] = event["message"].get("usage") or {}
        elif kind == "message_delta":
            record.setdefault("usage", {}).update(event.get("usage") or {})
            record["stop_reason"] = event["delta"].get("stop_reason")

    def log_message(self, *_):
        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "workspace", "state", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--allow-command", action="append", default=[])
    args = parser.parse_args()
    endpoint = HTTPServer(("127.0.0.1", 0), Relay)
    endpoint.key = os.environ["GLM_API_KEY"]
    endpoint.observed = []
    thread = Thread(target=endpoint.serve_forever, daemon=True)
    thread.start()
    command = [
        args.binary, "--workspace", args.workspace, "--data-dir", args.state, "resume",
        "--provider", "anthropic", "--protocol", "messages", "--model", "glm-5.4",
        "--endpoint", f"http://127.0.0.1:{endpoint.server_port}/messages",
        "--profile", "baseline", "--api-key-env", "JG_LOCAL_RELAY_KEY",
        "--max-runs", "1", "--max-steps", "3", "--max-tokens", "15000",
        "--max-output-tokens", "3500", "--timeout", "100", "--request-timeout", "60",
    ]
    for argv in args.allow_command:
        command.extend(["--allow-command", argv])
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG_LOCAL_RELAY_KEY"] = "loopback"
    try:
        with (args.out / "run.log").open("x") as log:
            outcome = subprocess.run(command, cwd=args.workspace, env=env, stdout=log,
                                     stderr=subprocess.STDOUT, timeout=130)
    finally:
        endpoint.shutdown()
        endpoint.server_close()
        thread.join()
        (args.out / "wire.json").write_text(json.dumps({
            "endpoint": ENDPOINT, "requests": endpoint.observed,
        }, indent=2) + "\n")
    return outcome.returncode


if __name__ == "__main__":
    raise SystemExit(main())
