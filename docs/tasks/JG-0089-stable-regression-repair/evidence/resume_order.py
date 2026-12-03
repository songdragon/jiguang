#!/usr/bin/env python3
"""Seed the frozen ordering failure, capture the corrective request, or run the official resume."""

import argparse
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from threading import Thread

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_order_regression import ATTEMPTS, TARGET

TASKS = Path(__file__).resolve().parents[2]
SCRIPT = TASKS / "JG-0079-regression-closeout/evidence/checkpoint.py"
SPEC = importlib.util.spec_from_file_location("checkpoint", SCRIPT)
checkpoint = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(checkpoint)

START = TASKS / "JG-0088-flash-compact-reservation/evidence/flash-candidate.diff"
STEERING = (
    "Finish the existing CLI integration regression. Production paging is present. "
    "Use the persisted ledger to check generated runs and their order. "
    "Preserve the required behavior and pass the registered checks."
)
CAP = 3235


def prepare(binary, case):
    checkpoint.prepare("events", case)
    workspace = case / "workspace"
    subprocess.run(["git", "apply", str(START)], cwd=workspace, check=True)
    target = workspace / TARGET
    contents = target.read_text()
    target.unlink()
    original = json.loads((case / "criteria.json").read_text())
    order_check = {
        "id": "regression", "requirement": f"Pass the registered integration regression {ATTEMPTS} times.",
        "after_write": TARGET,
        "argv": [sys.executable, "-I", str(Path(__file__).with_name("check_order_regression.py")),
                 "--case", str(case)],
    }
    checks = [*original, order_check]
    script = case / "seed.json"
    script.write_text(json.dumps([
        checkpoint.turn("write_file", path=TARGET, contents=contents, expected_sha256=None),
        {"action": "needs_input", "message": "Frozen starting checkpoint with observed failure."},
    ]))
    prefix = [binary, "--workspace", workspace, "--data-dir", case / "state"]
    options = [field for check in checks for field in ("--accept", json.dumps(check))]
    args = [*prefix, "run", (case / "task.txt").read_text(), *options, "--fake-script", script]
    with (case / "seed.log").open("x") as output:
        seeded = subprocess.run(args, cwd=workspace, stdout=output, stderr=subprocess.STDOUT, timeout=240)
    assert seeded.returncode == 1 and target.read_text() == contents, (case / "seed.log").read_text()
    observed = records(prefix, workspace)
    row = next(row for row in observed if row["kind"] == "tool_finished"
               and "jiguang-check-invocation:" in row["result"]["output"])
    proof = row["result"]["verification_evidence"]
    assert proof["criterion_id"] == "regression" and proof["exit_code"] != 0
    assert proof["after"] == proof["before"]
    return prefix, workspace, row


def records(prefix, workspace):
    raw = subprocess.check_output([*prefix, "status", "--events"], text=True, cwd=workspace, timeout=20)
    return list(map(json.loads, raw.splitlines()))


def options(steps):
    fmt = ["rustfmt", "--edition", "2024", "--config", "skip_children=true", TARGET]
    return ["--input", STEERING, "--max-steps", str(steps), "--max-tools", "16",
            "--max-output-tokens", "2500", "--timeout", "240", "--max-runs", "1",
            "--format-on-closeout", "format", "--allow-command", json.dumps(fmt)]


class Capture(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.requests.append(raw)
        if not self.server.control:
            self.send_error(400, "Offline request capture")
            return
        body = json.loads(raw)
        text = body["messages"][0]["content"][0]["text"]
        version = re.search(r"with version_id (\d+)\.", text)
        assert version is not None and "    run_ids.sort();\n" in text
        name = body["tools"][0]["name"]
        if name == "edit_lines":
            line = int(re.search(r"^(\d+) \|     run_ids\.sort\(\);$", text, re.M)[1])
            inputs = {"version_id": int(version[1]), "start_line": line, "end_line": line, "new": ""}
        else:
            inputs = {"path": TARGET, "version_id": int(version[1]),
                      "edits": [{"old": "    run_ids.sort();\n", "new": ""}]}
        edit = {"type": "tool_use", "id": "local-positive-control", "name": name, "input": inputs}
        events = [
            {"type": "message_start", "message": {"role": "assistant", "content": [],
                                                  "usage": {"input_tokens": 2000}}},
            {"type": "content_block_start", "index": 0, "content_block": edit},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": {"stop_reason": "tool_use"},
             "usage": {"output_tokens": 100}},
            {"type": "message_stop"},
        ]
        encoded = "".join(f"data: {json.dumps(event)}\n\n" for event in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def log_message(self, *_):
        pass


def probe(prefix, workspace, control=False, line_edits=False):
    with HTTPServer(("127.0.0.1", 0), Capture) as server:
        server.requests = []
        server.control = control
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            provider = ["--provider", "deepseek", "--model", "deepseek-flash", "--protocol", "messages",
                        "--profile", "deepseek-flash-messages-v8", "--thinking", "disabled",
                        "--endpoint", f"http://127.0.0.1:{server.server_port}/messages",
                        "--api-key-env", "JG89_OFFLINE_KEY"]
            # The loopback transport uses encoded bytes plus 128 as its estimate.
            args = [*prefix, "resume", *provider, *options(1), "--max-tokens", "9700"]
            run = subprocess.run(args, cwd=workspace, capture_output=True, text=True,
                                 timeout=245 if control else 40,
                                 env={**os.environ, "JG89_OFFLINE_KEY": "fixture-only"})
        finally:
            server.shutdown()
            thread.join()
    assert len(server.requests) == 1, run.stdout + run.stderr
    raw, = server.requests
    body = json.loads(raw)
    tools = [tool["name"] for tool in body["tools"]]
    assert tools == (["edit_lines"] if line_edits else ["edit_file"])
    text = body["messages"][0]["content"][0]["text"]
    for expected in ("run_ids.sort();", "pages_contain_same_rows", "ledger_run_ids_in_sequence",
                     "assert_eq!(selected, tagged);", "Keep strict workspace lints"):
        assert expected in text, expected
    conservative = (len(raw) + 1) // 2 + 128
    compact = (5 * len(raw) + 15) // 16 + 128
    syntax = {}
    if line_edits:
        props = body["tools"][0]["input_schema"]["properties"]
        assert sorted(props) == ["end_line", "new", "start_line", "version_id"]
        line = int(re.search(r"^(\d+) \|     run_ids\.sort\(\);$", text, re.M)[1])
        minimum, maximum = props["start_line"]["minimum"], props["end_line"]["maximum"]
        assert minimum <= line <= maximum
        syntax = {"tools": tools, "displayed_lines": [minimum, maximum], "diagnostic_source_line": line}
    return {"request_bytes": len(raw), "conservative_native_input": conservative,
            "compact_native_input": compact, "minimum_output": 768, "cap": CAP,
            "fits": compact + 768 <= CAP, **syntax,
            **(proved_control(prefix, workspace, run) if control else {})}


def proved_control(prefix, workspace, executed):
    assert executed.returncode == 0, executed.stdout + executed.stderr
    rows = records(prefix, workspace)
    settled = rows[-1]
    verified = settled["report"]["verified_checks"]
    final = settled["report"]["workspace_snapshot"]
    assert settled["report"]["outcome"] == "completed"
    assert len(verified) == 5 and all(item["evidence"]["before"] == item["evidence"]["after"] == final
                                      for item in verified)
    run = [row for row in rows if row.get("run_id") == settled["run_id"]]
    actions = [row["intent"]["call"]["tool"] for row in run if row["kind"] == "tool_started"]
    assert actions.count("edit_file") == 1 and actions.count("verify") == 5
    assert "run_command" not in actions
    check = next(row for row in run if row["kind"] == "tool_finished"
                 and (row["result"].get("verification_evidence") or {}).get("criterion_id") == "regression")
    assert f"{ATTEMPTS}/{ATTEMPTS} fresh fixture runs" in check["result"]["output"]
    return {"run_id": settled["run_id"], "outcome": settled["report"]["outcome"],
            "requests": sum(row["kind"] == "model_started" for row in run), "actions": actions,
            "verified_checks": len(verified), "stable_regression_attempts": ATTEMPTS,
            "origin": "local scripted control"}


def official(prefix, workspace, case):
    key = checkpoint.KEYS["deepseek"]
    assert os.environ.get(key), f"Missing {key}"
    child_env = {name: value for name, value in os.environ.items()
                 if not name.endswith("_API_KEY") or name == key}
    cmd = [*prefix, "resume", *checkpoint.MODELS["deepseek"],
           *options(2), "--max-tokens", str(CAP)]
    with (case / "resume.log").open("x") as output:
        run = subprocess.run(cmd, cwd=workspace, env=child_env,
                             stdout=output, stderr=subprocess.STDOUT, timeout=255)
    events = records(prefix, workspace)
    run_id = events[-1]["run_id"]
    bound = [row for row in events if row.get("run_id") == run_id]
    with (case / "judge.log").open("x") as output:
        score = subprocess.run([sys.executable, str(checkpoint.BENCH / "grade.py"),
                                "judge", "--case", case], stdout=output, stderr=subprocess.STDOUT,
                               timeout=840)
    assert score.returncode in (0, 1)
    (case / "official-events.jsonl").write_text("".join(json.dumps(item) + "\n" for item in bound))
    return {"run_id": run_id, "resume_exit": run.returncode, "cap": CAP,
            "grade": json.loads((case / "grade.json").read_text()),
            "report": bound[-1]["report"]}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("seed", "probe", "official", "control"))
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--case", type=Path, required=True)
    parser.add_argument("--line-edits", action="store_true", help="Expect the numbered-range tool in loopback mode.")
    args = parser.parse_args()
    case, binary = args.case.resolve(), args.binary.resolve()
    prefix, workspace, evidence = prepare(binary, case)
    result = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(),
              "starting_patch_sha256": sha256(START.read_bytes()).hexdigest(),
              "seed_verification_seq": evidence["seq"]}
    if args.mode in ("probe", "control"):
        result.update(probe(prefix, workspace, control=args.mode == "control", line_edits=args.line_edits))
    if args.mode == "official":
        result.update(official(prefix, workspace, case))
    print(json.dumps(result, indent=2))
