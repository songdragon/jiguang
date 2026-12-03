#!/usr/bin/env python3
"""Replay the CLI fixture, preserving the prior provider worktrees."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, observed_example, resume


def report(fixture):
    body, size = fixture.requests[-1]
    examples = observed_example(body)
    tools = [tool["name"] for tool in body["tools"]]
    return {"bytes": size, "tools": tools, "fixture_evidence": examples}


def gpt(candidate, checkpoint, workspace, out):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Record the repair request.")]]
        resume(candidate, checkpoint, workspace, out, "responses", fixture,
               profile="openai-responses-v9", max_tokens=22_000)
    record = report(fixture)
    (body, _) = fixture.requests[0]
    text = body_text(body)
    record["required_cli_argument_visible"] = "The CLI reports missing required argument" in text and "--verify" in text
    record["still_has_working_example"] = all(record["fixture_evidence"].values())
    assert record["required_cli_argument_visible"] and record["still_has_working_example"], record
    assert record["tools"] == ["edit_lines"], record
    scope = body["tools"][0]["parameters"]["properties"]
    record["line_range"] = [scope["start_line"]["enum"][0], scope["end_line"]["enum"][0]]
    return record


def flash(binary, root, sibling):
    workspace, state = root / "repo", root / "state"
    tests = workspace / "tests"
    tests.mkdir(parents=True)
    (workspace / "src").mkdir()
    (workspace / "src/lib.rs").write_text("")
    (workspace / "Cargo.toml").write_text(
        '[package]\nname = "empty-test-replay"\nversion = "0.1.0"\nedition = "2024"\n')
    shutil.copyfile(sibling, tests / "completion_contract.rs")
    subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=workspace, check=True)
    subprocess.run(["git", "init", "-q", "--template="], cwd=workspace, check=True)
    subprocess.run(["git", "add", "."], cwd=workspace, check=True)
    subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                    "-c", "core.hooksPath=/dev/null", "commit", "-qm", "Fixture"],
                   cwd=workspace, check=True)
    registered = {"id": "regression", "requirement": "Run an executable Rust regression",
                  "after_write": "tests/regression.rs",
                  "argv": ["cargo", "test", "--test", "regression", "--offline", "--locked",
                           "--target-dir", str(root / "target")]}
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JIGUANG_REPLAY_KEY"] = "fixture"
    cli = [binary, "--workspace", workspace, "--data-dir", state]
    with ProtocolFixture() as fixture:
        fixture.outputs = [
            [call("write_file", "empty", path="tests/regression.rs", contents="// placeholder\n",
                  expected_sha256=None),
             call("verify", "check", criterion_id="regression")],
            [call("request_input", "stop", message="Record the next request.")],
        ]
        args = [*cli, "run", "Add `tests/regression.rs` with an executable behavior test.",
                "--provider", "deepseek", "--protocol", "messages", "--model", "deepseek-flash",
                "--profile", "deepseek-flash-messages-v19", "--endpoint", fixture.endpoint("messages"),
                "--api-key-env", "JIGUANG_REPLAY_KEY", "--review-before-completion", "--max-tokens", "22000",
                "--accept", json.dumps(registered)]
        result = subprocess.run(args, env=env, capture_output=True, timeout=35)
        (root / "run.log").write_bytes(result.stdout + result.stderr)
        assert result.returncode == 1 and len(fixture.requests) == 2, (result.stdout, result.stderr)
        record = report(fixture)
        last_body, _ = fixture.requests[-1]
        record["zero_tests_in_request"] = "executed zero tests" in body_text(last_body)
    events = subprocess.check_output([*cli, "status", "--events"], env=env)
    rows = [json.loads(line) for line in events.splitlines()]
    reservations = [row["token_reservation"] for row in rows if row["kind"] == "model_started"]
    result, = [row["result"] for row in rows if row["kind"] == "tool_finished" and
               row["result"].get("verification_evidence") and "running 0 tests" in row["result"]["output"]]
    proof = result["verification_evidence"]
    return record | {"verification_status": result["status"], "exit_code": proof["exit_code"],
                     "no_tests_executed": proof.get("no_tests_executed", False),
                     "requests": len(fixture.requests),
                     "remaining_tokens_before_second_request": 22_000 - reservations[0]["input"]["tokens"]
                     - reservations[0]["output_tokens"],
                     "second_request_reservation": reservations[1]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "gpt-checkpoint", "gpt-workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    exact_gpt = gpt(args.candidate, args.gpt_checkpoint, args.gpt_workspace, args.out / "openai")
    sibling = args.gpt_workspace / "crates/jiguang-cli/tests/completion_contract.rs"
    before = flash(args.baseline, args.out / "flash-before", sibling)
    after = flash(args.candidate, args.out / "flash-after", sibling)
    assert before["verification_status"] == "ok" and before["exit_code"] == 0, before
    assert after["verification_status"] == "error" and after["exit_code"] == 0, after
    assert after["no_tests_executed"] and after["zero_tests_in_request"], after
    assert after["tools"] == ["edit_lines"] and all(after["fixture_evidence"].values()), after
    assert after["bytes"] < 5_000, after
    print(json.dumps({"openai_exact_checkpoint": exact_gpt, "flash_before": before, "flash_after": after}, indent=2))


if __name__ == "__main__":
    main()
