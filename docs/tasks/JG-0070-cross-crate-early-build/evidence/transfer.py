#!/usr/bin/env python3
"""Replay a wrong CLI integration assertion, then test same-Run repair with a real model."""
import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
import grade
import live_pair

OLDER = grade.HERE.parents[1] / "JG-0069-in-run-diagnostic-recovery" / "evidence"
sys.path.insert(0, str(OLDER))
from same_run import relay

GOAL = (
    "Finish the current check-status CLI change. Preserve the public core API, existing "
    "behavior and the integration regression. Fix the current failed check and verify the result."
)
REGRESSION = ["cargo", "test", "--offline", "--locked", "-p", "jiguang-cli", "--test", "check_status"]


def transfer(case, reference, binary, provider, remaining, early_route=False):
    grade.prepare(case, preflight=False)
    repo = case / "workspace"
    _, patch = grade.migration.paths_and_patch(reference)
    candidate = case / "reference.diff"
    candidate.write_text(patch)
    result = grade.run(["git", "apply", candidate], repo)
    grade.succeeded(result)
    source = repo / grade.TEST
    correct = source.read_text()
    assert correct.count('"workspace_changed"') == 1
    wrong = correct.replace('"workspace_changed"', '"not_run"')
    checks = grade.registered(case)[:2] + [
        {"id": "regression", "requirement": "Run the new CLI integration test.", "argv": REGRESSION}
    ]
    changes = {"path": grade.TEST, "contents": wrong,
               "expected_sha256": live_pair.models.common.sha(source)}
    actions = [("write_file", changes)] + [
        ("verify", {"criterion_id": check["id"]}) for check in checks
    ]
    env = live_pair.models.common.local_env()
    env["JIGUANG_REPLAY_TOKEN"] = "frozen-prefix-only"
    env["NO_PROXY"] = "127.0.0.1"
    if early_route:
        env["JIGUANG_EVAL_PREFER_REPAIR"] = "1"
    base = [binary, "--workspace", repo, "--data-dir", case / "state"]
    with relay(provider, actions, remaining, lambda: None) as (port, requests):
        env["JIGUANG_EVAL_RELAY_PORT"] = str(port)
        command = [
            *base, "run", GOAL, *live_pair.models.provider_args(provider),
            "--api-key-env", "JIGUANG_REPLAY_TOKEN", "--max-runs", "1", "--max-steps", "16",
            "--max-tools", "18", "--max-tokens", "65000", "--max-output-tokens", "4500",
            "--max-input-bytes", "96000", "--timeout", "300",
        ]
        for check in checks:
            command.extend(["--accept", json.dumps(check)])
        code = live_pair.models.common.run_live(command, case / "run.log", repo, env)
    final = json.loads(grade.succeeded(grade.run([*base, "status", "--json"], repo)))
    events = [json.loads(line) for line in grade.succeeded(grade.run(
        [*base, "status", "--events"], repo)).splitlines()]
    (case / "events.jsonl").write_text("".join(json.dumps(event) + "\n" for event in events))
    assert final["run"]["resumed_from"] is None
    writes, observed = live_pair.activity(events)
    assert len(observed) >= 3 and writes, "The four frozen turns did not execute"
    assert [row["status"] for row in observed[:3]] == ["ok", "ok", "error"]
    assert observed[2]["same_snapshot"] and observed[2]["exit_code"] == 101
    attempts = [event for event in events if event["kind"] == "model_started"]
    reads = [
        entry["call"] for event in events if event["kind"] == "tool_batch_accepted"
        for entry in event["calls"] if entry["call"]["tool"] == "read_file"
        and not entry.get("replay")
    ]
    result = grade.run([sys.executable, "-I", grade.HERE / "grade.py", "judge", "--case", case],
                       repo, timeout=650)
    (case / "judge.log").write_text(result.stdout + result.stderr)
    report = final["report"]
    matched = [row["criterion_id"] for row in report["verified_checks"]
               if row["evidence"]["before"] == row["evidence"]["after"] == report["workspace_snapshot"]]
    record = {
        "provider": provider, "model": final["run"]["model"]["model"], "same_run": True,
        "requests": requests, "official_tokens": report["known_tokens"] - (65000 - remaining),
        "early_route": early_route,
        "route_triggered": "Evaluation: prefer scoped repair" in (case / "run.log").read_text(),
        "runner_sha256": live_pair.models.common.sha(binary),
        "remaining": remaining, "input_bytes": [event["input_bytes"] for event in attempts],
        "host_reads": reads, "actual_writes": writes, "checks": observed,
        "outcome": final["outcome"], "matched_criteria": matched,
        "independent": json.loads((case / "grade.json").read_text()),
        "delivered": code == 0 and result.returncode == 0 and set(matched) == {
            "behavior", "compile", "regression"},
    }
    grade.write(case / "receipt.json", record)
    print(json.dumps({key: record[key] for key in ("provider", "official_tokens", "host_reads",
                   "outcome", "delivered")}, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "reference", "binary"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--provider", choices=("openai", "deepseek"), required=True)
    parser.add_argument("--remaining", type=int, default=5200)
    parser.add_argument("--early-route", action="store_true")
    args = parser.parse_args()
    transfer(args.out.resolve(), args.reference.resolve(), args.binary.resolve(),
             args.provider, args.remaining, args.early_route)


if __name__ == "__main__":
    main()
