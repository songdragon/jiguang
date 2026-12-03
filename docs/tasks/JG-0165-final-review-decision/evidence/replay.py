#!/usr/bin/env python3
"""Replay the same verified Flash patch with one or two review requests available."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
source = TASKS / "JG-0161-regression-adequacy/evidence/checkpoint.py"
spec = spec_from_file_location("checkpoint", source)
checkpoint = module_from_spec(spec)
spec.loader.exec_module(checkpoint)
bench = checkpoint.base.prior.bench
fixture = checkpoint.load("protocol_fixture", checkpoint.ROOT / "evals/recover.py")
CASE = TASKS / "JG-0162-scoped-regression-repair/evidence/flash-formatted"
PATCH = CASE / "candidate.diff"
GRADE = json.loads((CASE / "grade.json").read_text())
REPLAY = TASKS / "JG-0163-final-write-closeout/evidence/flash-replay-events.jsonl"
TEST = "crates/jiguang-cli/tests/search_preview.rs"
CHECKS = {"behavior", "compile", "format", "quality", "regression"}


def prepare(directory):
    bench.prepare("search", directory)
    assert GRADE["pass"] and sha256(PATCH.read_bytes()).hexdigest() == GRADE["patch_sha256"]
    subprocess.run(["git", "apply", PATCH], cwd=directory / "workspace", check=True)
    sources = [*(d / "events.jsonl" for d in checkpoint.SOURCES["flash"]), REPLAY]
    events = "\n".join(path.read_text().rstrip() for path in sources)
    rows = list(map(json.loads, events.splitlines()))
    assert [row["seq"] for row in rows] == list(range(1, 200))
    for old_root in (*checkpoint.OLD_ROOTS["flash"], "/private/tmp/jg163/flash"):
        events = re.sub(re.escape(old_root) + r'(?=/|"|\\n)', lambda _: str(directory), events)
    events = (events.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(checkpoint.ROOT))
                    .replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable))
    seed = directory / "seed.jsonl"
    seed.write_text(events + "\n")
    checkpoint.base.install_cli_checkpoint(directory, seed)
    return rows[-1]["task_id"]


def run(binary, directory, verdict, steps=1, tokens=32000):
    task = prepare(directory)
    cli = [binary, "--workspace", directory / "workspace", "--data-dir", directory / "state"]
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_REPLAY_API_KEY"] = "loopback"
    decision = {"outcome": verdict, "message": "One concrete result from the review fixture."}
    if verdict == "repair_regression":
        decision["criterion_id"] = "regression"
    if verdict == "needs_input":
        decision["message"] = "Need the test's proof of preserving the first occurrence."
    with fixture.ProtocolFixture() as server:
        def respond():
            wire, _ = server.requests[-1]
            if verdict == "stale":
                with (directory / "workspace" / TEST).open("a") as file:
                    file.write("\n// A concurrent change after the request was prepared.\n")
                decision["outcome"] = "finish"
            if verdict == "discover" and wire.get("tools"):
                output = fixture.call("list_files", "review-discovery", path=None)
            elif verdict == "tool" and not wire.get("tools"):
                output = fixture.call("list_files", "unexpected-tool", path=None)
            else:
                output = {"type": "message", "content": [{"text": json.dumps(decision)}]}
            server.outputs = [[output]]

        server.on_first = respond
        command = [*cli, "resume", task, "--provider", "deepseek", "--model", "deepseek-flash",
                   "--endpoint", server.endpoint("messages"), "--protocol", "messages",
                   "--thinking", "enabled", "--profile", "deepseek-flash-messages-v19",
                   "--api-key-env", "JG_REPLAY_API_KEY", "--max-steps", str(steps),
                   "--max-tokens", str(tokens), "--max-output-tokens", "1900",
                   "--max-input-bytes", "32000", "--max-tools", "16", "--request-timeout", "5",
                   "--review-before-completion"]
        result = subprocess.run(command, env=env, text=True, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=35)
    (directory / "cli.log").write_text(result.stdout)
    tape = subprocess.check_output([*cli, "status", task, "--events", "--after", "199"], env=env, text=True)
    (directory / "events.jsonl").write_text(tape)
    rows = list(map(json.loads, tape.splitlines()))
    report = rows[-1]["report"]
    data = {"outcome": report["outcome"], "message": report["message"],
            "requests": len(server.requests), "tool_calls": report["tools"],
            "verified": sorted(item["criterion_id"] for item in report["verified_checks"])}
    if server.requests:
        wire, size = server.requests[0]
        blocks = [block["text"] for msg in wire["messages"] for block in msg["content"]
                  if block["type"] == "text"]
        text = "\n".join(blocks)
        facts, = (json.loads(block) for block in blocks
                  if block.startswith("{") and "failed_checks_before_first_recorded_edit" in block)
        system = json.dumps(wire.get("system", ""))
        data.update(request_bytes=size, has_tools=bool(wire.get("tools")),
                    current_snapshot_guidance="claims to verify against the current diff" in system,
                    prior_report_retained="The required search tool description edit is still missing"
                    in facts["user_input"],
                    full_diff="Complete working-tree diff" in text,
                    pre_edit_failure=any(row["criterion_id"] == "behavior"
                                         for row in facts["failed_checks_before_first_recorded_edit"]),
                    witnessed_checks=sorted(row["criterion_id"] for row in facts.get("verified_checks", [])),
                    all_changed_lines=all(line in text for line in PATCH.read_text().splitlines()
                                          if line.startswith(("+", "-"))))
    data["repair_recorded"] = any(row["kind"] == "review_repair_requested" for row in rows)
    errors = [row["error"]["message"] for row in rows if row["kind"] == "model_finished" and row["error"]]
    if errors:
        data["model_errors"] = errors
    return data


def truncated_review(binary, directory):
    root = directory / "workspace"
    root.mkdir(parents=True)
    subprocess.run(["git", "init", "--quiet", "--template="], cwd=root, check=True)
    (root / "artifact.txt").write_text("captured fixture row\n" * 20_000)
    cli = [binary, "--workspace", root, "--data-dir", directory / "state"]
    script = directory / "fake.json"
    script.write_text(json.dumps([
        {"action": "tool", "call": {"tool": "verify", "criterion_id": "exists"}},
        {"action": "finish", "message": "Fixture verified."},
    ]))
    check = json.dumps({"id": "exists", "requirement": "The fixture exists",
                       "argv": ["test", "-s", "artifact.txt"]})
    subprocess.run([*cli, "run", "Verify the generated artifact",
                    "--accept", check, "--fake-script", script], capture_output=True, check=True)
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_REPLAY_API_KEY"] = "loopback"
    with fixture.ProtocolFixture() as server:
        result = subprocess.run(
            [*cli, "resume", "--provider", "deepseek", "--protocol", "messages",
             "--model", "deepseek-flash", "--profile", "deepseek-flash-messages-v19",
             "--endpoint", server.endpoint("messages"), "--api-key-env", "JG_REPLAY_API_KEY",
             "--max-steps", "1", "--review-before-completion"],
            env=env, capture_output=True, text=True, timeout=25,
        )
    assert result.returncode == 1 and not server.requests, result.stdout
    status = json.loads(subprocess.check_output([*cli, "status", "--json"], env=env))
    report = status["report"]
    assert report["outcome"] == "needs_input" and report["workspace_diff"]["truncated"], report
    assert [item["criterion_id"] for item in report["verified_checks"]] == ["exists"], report
    assert "complete text diff" in report["message"], report
    return {"outcome": report["outcome"], "requests": len(server.requests),
            "truncated": report["workspace_diff"]["truncated"], "message": report["message"]}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=name != "after")
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    before = run(args.before, args.out / "before", "discover")
    assert before["has_tools"] and before["tool_calls"] == 1
    runs = {"before": before}
    if args.after:
        runs["two_requests_allowed"] = run(args.after, args.out / "two-steps", "finish", 2)
        assert runs["two_requests_allowed"]["has_tools"]
        for verdict, outcome in (("finish", "completed"), ("needs_input", "needs_input"),
                                 ("repair_regression", "budget_exhausted"), ("stale", "blocked"),
                                 ("tool", "budget_exhausted")):
            data = run(args.after, args.out / verdict, verdict)
            runs[verdict] = data
            assert data["outcome"] == outcome and not data["has_tools"] and data["tool_calls"] == 0, data
            assert data["full_diff"] and data["all_changed_lines"] and data["pre_edit_failure"], data
            assert set(data["witnessed_checks"]) == CHECKS, data
            assert data["current_snapshot_guidance"] and data["prior_report_retained"], data
            assert data["repair_recorded"] == (verdict == "repair_regression"), data
            if verdict == "tool":
                assert data["model_errors"] == ["A completion-only request cannot execute tools."], data
        small = run(args.after, args.out / "insufficient", "finish", tokens=1000)
        assert small["outcome"] == "budget_exhausted" and small["requests"] == 0, small
        runs["insufficient"] = small
        runs["truncated"] = truncated_review(args.after, args.out / "truncated")
    print(json.dumps(runs, indent=2))
