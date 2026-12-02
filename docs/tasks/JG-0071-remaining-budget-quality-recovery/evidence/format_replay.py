#!/usr/bin/env python3
"""Replay a real Rustfmt failure inside one Run and score the resulting patch."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "JG-0070-cross-crate-early-build" / "evidence"))
from transfer import GOAL, relay, grade, live_pair
from format_only import files

STYLE = ["cargo", "fmt", "--all", "--", "--check"]


def checkpoint(case, patch):
    grade.prepare(case, preflight=False)
    repo = case / "workspace"
    grade.succeeded(grade.run(["git", "apply", patch], repo))
    before = files(repo)
    failure = grade.run(STYLE, repo)
    headers = re.findall(r"(?m)^Diff in (.*):(\d+):$", failure.stdout)
    assert len(headers) == 1 and failure.returncode == 1
    path = str(Path(headers[0][0]).relative_to(repo))
    assert path in before and path in grade.ALLOWED
    source = repo / path
    wrong = source.read_text()
    grade.succeeded(grade.run(["cargo", "fmt", "--all"], repo))
    after = files(repo)
    assert before.keys() == after.keys()
    assert [name for name in before if before[name] != after[name]] == [path]
    write = ("write_file", {"path": path, "contents": wrong, "expected_sha256": after[path]})
    return repo, path, write, before[path], after[path]


def exercise(case, patch, binary, provider, remaining, scoped):
    repo, path, write, bad_digest, formatted_digest = checkpoint(case, patch)
    checks = grade.registered(case)
    checks.insert(2, {"id":"format", "requirement":"Run the standalone workspace Rustfmt check.",
                      "argv":STYLE})
    actions = [write] + [("verify", {"criterion_id":check["id"]}) for check in checks[:3]]
    env = live_pair.models.common.local_env()
    env.update(JIGUANG_REPLAY_TOKEN="frozen-prefix-only", NO_PROXY="127.0.0.1",
               JIGUANG_EVAL_PREFER_REPAIR="1")
    if scoped:
        env["JIGUANG_EVAL_SCOPED_FORMAT"] = "1"
    base = [binary, "--workspace", repo, "--data-dir", case / "state"]
    with relay(provider, actions, remaining, lambda: None) as (port, requests):
        env["JIGUANG_EVAL_RELAY_PORT"] = str(port)
        command = [
            *base, "run", GOAL, *live_pair.models.provider_args(provider),
            "--api-key-env", "JIGUANG_REPLAY_TOKEN", "--max-runs", "1", "--max-steps", "15",
            "--max-tools", "18", "--max-tokens", "65000", "--max-output-tokens", "4500",
            "--max-input-bytes", "96000", "--timeout", "300",
        ]
        for check in checks:
            command += ["--accept", json.dumps(check)]
        code = live_pair.models.common.run_live(command, case / "run.log", repo, env)
    final = json.loads(grade.succeeded(grade.run([*base, "status", "--json"], repo)))
    events = [json.loads(line) for line in grade.succeeded(grade.run(
        [*base, "status", "--events"], repo)).splitlines()]
    (case / "events.jsonl").write_text("".join(json.dumps(event) + "\n" for event in events))
    assert final["run"]["resumed_from"] is None
    assert all(event["run_id"] == final["run"]["id"] for event in events
               if event["kind"] in ("model_started", "tool_started"))
    writes, results = live_pair.activity(events)
    assert [result["criterion"] for result in results[:3]] == ["behavior", "compile", "format"]
    assert [result["status"] for result in results[:3]] == ["ok", "ok", "error"]
    assert results[2]["exit_code"] == 1 and results[2]["same_snapshot"]
    assert results[1]["snapshot"] == results[2]["snapshot"]
    observed_format = next(event["result"]["output"] for event in events
                           if event["seq"] == results[2]["seq"])
    assert f"/{path}:" in observed_format
    judge = grade.run([sys.executable, "-I", grade.HERE / "grade.py", "judge", "--case", case],
                      repo, timeout=630)
    (case / "judge.log").write_text(judge.stdout + judge.stderr)
    report = final["report"]
    checks_done = [check["criterion_id"] for check in report["verified_checks"]
                   if check["evidence"]["before"] == check["evidence"]["after"]
                   == report["workspace_snapshot"]]
    reads = [planned["call"] for event in events if event["kind"] == "tool_batch_accepted"
             for planned in event["calls"] if planned["call"]["tool"] == "read_file"
             and not planned.get("replay")]
    row = {
        "fixture":patch.stem, "patch_sha256":live_pair.models.common.sha(patch),
        "runner_sha256":live_pair.models.common.sha(binary), "model":final["run"]["model"]["model"],
        "provider":provider, "scoped":scoped, "same_run":True, "target":path,
        "bad_sha256":bad_digest, "formatted_sha256":formatted_digest,
        "actual_sha256":hashlib.sha256((repo / path).read_bytes()).hexdigest(),
        "remaining":remaining, "official_tokens":report["known_tokens"] - (65000 - remaining),
        "outcome":final["outcome"], "observed_checks":results,
        "writes":writes, "host_reads":reads, "requests":requests,
        "matched_criteria":checks_done, "current_quality_errors":[
            match.group(0) for match in re.finditer(r"(?m)^error: this function has too many arguments.*",
                                                    judge.stdout + judge.stderr)
        ],
        "independent":json.loads((case / "grade.json").read_text()),
        "delivered":code == 0 and judge.returncode == 0
                    and set(checks_done) == {"behavior", "compile", "format", "quality"},
    }
    grade.write(case / "receipt.json", row)
    print(json.dumps({key:row[key] for key in ("fixture", "provider", "scoped", "outcome",
                                              "official_tokens", "host_reads", "delivered")}, indent=2))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for field in ("out", "patch", "binary"):
        cli.add_argument("--" + field, type=Path, required=True)
    cli.add_argument("--provider", choices=("openai", "deepseek"), required=True)
    cli.add_argument("--remaining", type=int, default=5600)
    cli.add_argument("--scoped", action="store_true")
    args = cli.parse_args()
    exercise(args.out.resolve(), args.patch.resolve(), args.binary.resolve(),
             args.provider, args.remaining, args.scoped)


if __name__ == "__main__":
    main()
