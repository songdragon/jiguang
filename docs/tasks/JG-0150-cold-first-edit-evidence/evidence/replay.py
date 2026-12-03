#!/usr/bin/env python3
"""Send the recorded cold-start tool replies through the real CLI on loopback."""

import argparse
from hashlib import sha256
from http.server import BaseHTTPRequestHandler
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "evals"))
from recover import ProtocolFixture, assistant_blocks, call, connection, messages_events

source = ROOT / "docs/tasks/JG-0091-clean-tree-matrix/evidence/run_matrix.py"
spec = spec_from_file_location("cold_matrix", source)
matrix = module_from_spec(spec)
spec.loader.exec_module(matrix)

CASES = {
    "openai-events": ("openai", "gpt-6.2-sol", "responses", "openai-responses-v9", 1),
    "deepseek-search": ("deepseek", "deepseek-flash", "messages", "deepseek-flash-messages-v19", 1),
    "glm-search": ("anthropic", "glm-5.4", "messages", "baseline", 2),
}


class MeteredHandler(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        request = json.loads(raw)
        self.server.requests.append((request, len(raw)))
        output, usage = self.server.outputs.pop(0)
        if self.path == "/responses":
            events = [{"type": "response.completed", "response": {
                "status": "completed", "output": output, "usage": usage}}]
        else:
            thinking = request.get("thinking", {}).get("type")
            blocks = assistant_blocks(output, thinking == "enabled" and thinking, self.server.signature)
            events = list(messages_events(blocks, True))
            events[0]["message"]["usage"] = {"input_tokens": usage["input_tokens"]}
            events[-2]["usage"] = {"output_tokens": usage["output_tokens"]}
        payload = "".join(f"data: {json.dumps(event)}\n\n" for event in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *_):
        pass


def recorded_replies(path, count):
    replies, usage = [], None
    for event in map(json.loads, path.read_text().splitlines()):
        if event["kind"] == "model_finished":
            usage = event["usage"]
        if event["kind"] == "tool_batch_accepted" and all(item.get("replay") for item in event["calls"]):
            calls = [item["replay"]["call"] for item in event["calls"]]
            replies.append(([dict(kind, status="completed", type="function_call") for kind in calls], usage))
            if len(replies) == count:
                return replies
    raise ValueError(f"Missing recorded replies in {path}")


def visible_metrics(request, size):
    text = json.dumps(request, ensure_ascii=False)
    tools = [tool["name"] for tool in request.get("tools", [])]
    return dict(bytes=size, tools=tools,
                cli_evidence="current_behavior_and_cli_source" in text,
                cli_declaration="#" in text and "after: u64" in text and "Status {" in text,
                cli_dispatch="inspection::status(" in text,
                cli_signature="pub(crate) async fn status(" in text,
                helper_definition="fn preview(text: &str, limit: usize)" in text,
                helper_call="preview(line, 512)" in text,
                search_body="line.contains(query)" in text,
                named_test_missing=any(field in text for field in (
                    'regression_to_create_after_cli_repair', 'registered_file_to_create_after_repair', '"pending_file"')),
                version_visible="version_id=" in text or '\\"version_id\\"' in text,
                digest_visible="sha256=" in text or '\\"expected_sha256\\"' in text,
                indexed_source=source_rows(request))


def source_rows(request):
    blocks = ([row.get("content") for row in request["input"]] if "input" in request else
              [block.get("text") for msg in request["messages"] for block in msg["content"]])
    indexed = []
    for text in blocks:
        if not isinstance(text, str) or not text.startswith("{"):
            continue
        facts = json.loads(text)
        excerpts = facts.get("source_view", []) + facts.get("current_behavior_and_cli_source", {}).get("source", [])
        for row in excerpts:
            source = row.get("source", row.get("untrusted_source", ""))
            numbers = [int(line.split(" | ", 1)[0]) for line in source.splitlines()
                       if " | " in line and line.split(" | ", 1)[0].isdigit()]
            indexed.append(dict(path=row["path"], version_id=row["version_id"], numbers=numbers,
                                digest_available="expected_sha256" in row))
    return indexed


def trial(binary, case, archived, directory, cached, recorded=None, changed_paths=()):
    provider, model, protocol, profile, count = CASES[case]
    subject = case.rsplit("-", 1)[1]
    directory.parent.mkdir(parents=True, exist_ok=True)
    matrix.prepare_one(subject, case.split("-", 1)[0], directory)
    if cached:
        (directory / "target").symlink_to(cached / case / "target", target_is_directory=True)
    work = directory / "workspace"
    replies = recorded_replies(archived / case / "events.jsonl", count) if recorded is None else list(recorded)
    count = len(replies)
    replies.append(([call("request_input", "replay-stop", message="Captured the request.")],
                    {"input_tokens": 1700, "output_tokens": 30}))
    flags = [item for check in json.loads((directory / "registered-criteria.json").read_text())
             for item in ("--accept", json.dumps(check))]
    cli = [binary, "--workspace", work, "--data-dir", directory / "state"]
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG150_REPLAY_KEY"] = "loopback"
    with ProtocolFixture() as server:
        server.RequestHandlerClass = MeteredHandler
        server.outputs = replies.copy()
        binding = connection(provider, model, server.endpoint(protocol), protocol,
                             "enabled" if case.startswith("deepseek-") else None)
        command = [*cli, "run", (directory / "task.txt").read_text(), *binding, "--profile", profile,
                   "--api-key-env", "JG150_REPLAY_KEY", "--max-tokens", "26000", "--max-steps", str(count + 1),
                   "--max-tools", "46", "--max-input-bytes", "32000", "--max-output-tokens", "6000", *flags]
        with (directory / "replay.log").open("x") as log:
            subprocess.run(command, cwd=work, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=360)
    output = subprocess.check_output([*cli, "status", "--events"], cwd=work, env=env)
    events = [json.loads(row) for row in output.splitlines()]
    status = subprocess.check_output(["git", "status", "--porcelain"], cwd=work, text=True)
    assert {row[3:] for row in status.splitlines()} == set(changed_paths), status
    assert len(server.requests) == count + 1, (directory / "replay.log").read_text()
    starts = [event["seq"] for event in events if event["kind"] == "model_started"]
    report = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(), "requests": []}
    for index, (request, size) in enumerate(server.requests):
        (directory / f"request-{index + 1}.json").write_text(json.dumps(request, ensure_ascii=False))
        metrics = visible_metrics(request, size)
        after = starts[index - 1] if index else 0
        calls = [event["intent"] for event in events
                 if event["kind"] == "tool_started" and after < event["seq"] < starts[index]]
        metrics["preceding_calls"] = [intent["call"] for intent in calls]
        metrics["preceding_runtime_calls"] = [intent["call"] for intent in calls if not intent.get("replay")]
        report["requests"].append(metrics)
    report["outcome"] = events[-1]["report"]["outcome"]
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "archived", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--cached", type=lambda value: Path(value).resolve())
    parser.add_argument("--case", action="append", choices=tuple(CASES))
    args = parser.parse_args()
    results = {}
    for case in args.case or CASES:
        results[case] = {name: trial(binary, case, args.archived, args.out / case / name, args.cached)
                        for name, binary in (("baseline", args.baseline), ("candidate", args.candidate))}
    print(json.dumps(results, indent=2), flush=True)
    for case, trials in results.items():
        before, after = [row["requests"][-1] for row in trials.values()]
        if case == "openai-events":
            assert not before["cli_evidence"]
            assert all(after[key] for key in ("cli_evidence", "cli_declaration", "cli_dispatch", "cli_signature"))
            assert after["bytes"] < before["bytes"] and after["version_visible"]
        elif case == "deepseek-search":
            assert before["helper_call"] and not before["helper_definition"]
            assert after["helper_call"] and after["helper_definition"] and after["version_visible"]
        else:
            assert not before["search_body"] and after["search_body"]
            assert after["digest_visible"] and after["named_test_missing"]


if __name__ == "__main__":
    main()
