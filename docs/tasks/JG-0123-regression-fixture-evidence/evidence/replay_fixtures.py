#!/usr/bin/env python3
"""Check actual CLI request evidence before test creation and on both failed checkpoints."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0120-gpt-quality-preflight/evidence"))
from replay_preflight import ProtocolFixture, call, resume


def body_text(request):
    if "input" in request:
        return "\n".join(item.get("content", "") for item in request["input"]
                         if item.get("role") == "user")
    return "\n".join(block["text"] for message in request["messages"]
                     if message["role"] == "user"
                     for block in message["content"] if block["type"] == "text")


def observed_example(request):
    readable = body_text(request).replace('\\"', '"')
    return {
        "sibling_source": "tests/completion_contract.rs" in readable,
        "accept_and_position": '["run", "Accept age 18", "--accept"' in readable,
        "fake_script_argument": '.arg("--fake-script")' in readable,
        "durable_events_invocation": '["status", "--events"]' in readable,
    }


def replay_repair(binary, checkpoint, workspace, out, protocol, profile):
    with ProtocolFixture() as server:
        server.outputs = [[call("request_input", "stop", message="Record the focused fixture request.")]]
        events = resume(binary, checkpoint, workspace, out, protocol, server,
                        profile=profile, max_tokens=32_000)
    [(request, size)] = server.requests
    observed = observed_example(request)
    assert all(observed.values()), observed
    assert [tool["name"] for tool in request["tools"]] == ["edit_lines"]
    properties = request["tools"][0].get("parameters", request["tools"][0].get("input_schema"))["properties"]
    current = events[-1]["run_id"]
    actions = [row["intent"]["call"] for row in events
               if row["kind"] == "tool_started" and row["run_id"] == current]
    return {"bytes": size, "evidence": observed, "runtime_calls": actions,
            "start_line": properties["start_line"]["enum"][0], "end_line": properties["end_line"]["enum"][0]}


def replay_creation(binary, root, sibling, provider, protocol, profile):
    workspace, state = root / "repo", root / "data"
    (workspace / "tests").mkdir(parents=True)
    target = workspace / "implementation.rs"
    initial = b"fn ready() -> bool { false }\n"
    target.write_bytes(initial)
    shutil.copyfile(sibling, workspace / "tests/completion_contract.rs")
    subprocess.run(["git", "-C", workspace, "init", "-q"], check=True)
    subprocess.run(["git", "-C", workspace, "add", "."], check=True)
    subprocess.run(["git", "-C", workspace, "-c", "user.name=Fixture", "-c",
                    "user.email=fixture@example.invalid", "-c", "core.hooksPath=/dev/null",
                    "commit", "-qm", "Fixture"], check=True)
    checks = [
        {"id": "behavior", "requirement": "Public behavior passes", "argv": ["true"]},
        {"id": "quality", "requirement": "Quality preflight passes", "argv": ["true"]},
        {"id": "regression", "requirement": "Create the required regression", "argv": ["true"],
         "after_write": "tests/regression.rs"},
    ]
    flags = [item for check in checks for item in ("--accept", json.dumps(check))]
    model = "gpt-6.2-sol" if protocol == "responses" else "deepseek-flash"
    env = dict(os.environ, JG123_TEST_KEY="loopback-fixture")
    cli = [binary, "--workspace", workspace, "--data-dir", state]
    with ProtocolFixture() as server:
        server.outputs = [
            [call("write_file", "change", path=target.name, contents="fn ready() -> bool { true }\n",
                  expected_sha256=hashlib.sha256(initial).hexdigest()),
             call("verify", "check", criterion_id="behavior")],
            [call("request_input", "stop", message="Record the regression request.")],
        ]
        result = subprocess.run(
            [*cli, "run", "Update `implementation.rs` and write `tests/regression.rs`.",
             "--provider", provider, "--protocol", protocol, "--model", model, "--profile", profile,
             "--endpoint", server.endpoint(protocol), "--api-key-env", "JG123_TEST_KEY",
             "--max-tokens", "32000", *flags],
            env=env, capture_output=True, text=True, timeout=30,
        )
        assert result.returncode == 1 and len(server.requests) == 2, result.stdout + result.stderr
        request, size = server.requests[1]
    observed = observed_example(request)
    assert all(observed.values()), observed
    assert [tool["name"] for tool in request["tools"]] == ["create_file"]
    return {"bytes": size, "evidence": observed}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "gpt", "gpt-workspace", "flash", "flash-workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--case", choices=("create", "repair"), required=True)
    args = parser.parse_args()
    cases = [
        ("openai", "responses", "openai-responses-v9", args.gpt, args.gpt_workspace),
        ("deepseek", "messages", "deepseek-flash-messages-v19", args.flash, args.flash_workspace),
    ]
    report = {}
    for provider, protocol, profile, checkpoint, workspace in cases:
        out = args.out / provider
        if args.case == "repair":
            out.parent.mkdir(parents=True, exist_ok=True)
            report[provider] = replay_repair(args.binary, checkpoint, workspace, out, protocol, profile)
        else:
            sibling = workspace / "crates/jiguang-cli/tests/completion_contract.rs"
            report[provider] = replay_creation(args.binary, out, sibling, provider, protocol, profile)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
