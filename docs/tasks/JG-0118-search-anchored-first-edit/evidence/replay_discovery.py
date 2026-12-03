#!/usr/bin/env python3
"""Compare the two CLI adapters using a local, scripted discovery reply."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[4] / "evals"))
from recover import ProtocolFixture, call, connection


MODELS = [
    ("openai", "gpt-6.2-sol", "responses", "openai-responses-v9", None),
    ("deepseek", "deepseek-flash", "messages", "deepseek-flash-messages-v19", "enabled"),
]
SOURCE = "src/search.rs"
MARKER = "visible_behavior_branch"


def run_case(binary, case, model):
    provider, model_id, protocol, profile, thinking = model
    workspace = case / "workspace"
    (workspace / "src").mkdir(parents=True)
    code = {399: "fn search() {", 444: f"    {MARKER}();", 467: "}"}
    (workspace / SOURCE).write_text(
        "".join(code.get(line, "// original source") + "\n" for line in range(1, 501))
    )
    subprocess.run(["git", "init", "-q", workspace], check=True)
    subprocess.run(["git", "-C", workspace, "add", SOURCE], check=True)
    subprocess.run(
        ["git", "-C", workspace, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
         "commit", "-qm", "Original checkout"],
        check=True,
    )
    fixture = case / "check.py"
    fixture.write_text("raise SystemExit(1)\n")
    checks = [
        {"id": "behavior", "requirement": "Reproduce the failure", "argv": [sys.executable, str(fixture)]},
        {"id": "regression", "requirement": "Add a regression", "argv": [sys.executable, str(fixture)],
         "after_write": "tests/search.rs"},
    ]
    prefix = [binary, "--workspace", workspace, "--data-dir", case / "state"]
    env = dict(os.environ, JG118_FIXTURE_KEY="loopback-only")
    with ProtocolFixture(thinking=thinking) as server:
        server.outputs = [
            [call("verify", "baseline", criterion_id="behavior"),
             call("search", "implementation", query="fn search", path=SOURCE)],
            [call("request_input", "stop", message="End the scripted replay.")],
        ]
        bindings = connection(provider, model_id, server.endpoint(protocol), protocol, thinking)
        args = [*prefix, "run", f"Fix the behavior in `{SOURCE}`. Add `tests/search.rs`.",
                *bindings, "--profile", profile, "--api-key-env", "JG118_FIXTURE_KEY", "--max-tokens", "32000",
                *[item for check in checks for item in ("--accept", json.dumps(check))]]
        finished = subprocess.run(args, env=env, capture_output=True, text=True, timeout=30)
        assert finished.returncode == 1, finished.stdout + finished.stderr
        assert len(server.requests) == 2, finished.stdout + finished.stderr
        request, size = server.requests[1]
    events = subprocess.check_output([*prefix, "status", "--events"], text=True, timeout=15)
    rows = [json.loads(line) for line in events.splitlines()]
    second_start = [row["seq"] for row in rows if row["kind"] == "model_started"][1]
    reads = [
        row["intent"]["call"] for row in rows
        if row["kind"] == "tool_started" and row["seq"] < second_start
        and row["intent"]["call"]["tool"] == "read_file"
    ]
    status = json.loads(subprocess.check_output([*prefix, "status", "--json"], timeout=15))
    assert status["report"]["outcome"] == "needs_input"
    return {"read_before_second_request": reads, "branch_visible": MARKER in json.dumps(request),
            "second_request_bytes": size, "second_request_tools": [tool["name"] for tool in request["tools"]]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    results = {}
    for model in MODELS:
        provider = model[0]
        before = run_case(args.baseline.resolve(), args.out / provider / "baseline", model)
        after = run_case(args.candidate.resolve(), args.out / provider / "candidate", model)
        assert not before["read_before_second_request"] and not before["branch_visible"], before
        assert after["read_before_second_request"] == [
            {"tool": "read_file", "path": SOURCE, "start_line": 395, "end_line": 471}
        ] and after["branch_visible"], after
        if provider == "deepseek":
            assert "search" not in after["second_request_tools"], after
        results[provider] = {"baseline": before, "candidate": after}
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
