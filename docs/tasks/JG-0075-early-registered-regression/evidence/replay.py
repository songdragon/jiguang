#!/usr/bin/env python3
"""Replay a confirmed write of each frozen GPT regression with the Fake provider."""

import argparse
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
BENCH = Path(__file__).resolve().parents[2] / "JG-0073-blind-self-development" / "evidence"
sys.path.insert(0, str(BENCH))
from grade import prepare
from public_checks import cargo_args, turn

REGRESSIONS = {"events": "event_pages", "search": "search_preview"}
DIAGNOSTICS = {
    "events": "Event version conflict for task other at version 0.",
    "search": "the following required arguments were not provided:",
}


def regression(subject, case):
    target = REGRESSIONS[subject]
    return {
        "id": "regression",
        "requirement": "Run the named integration regression and fix any failure.",
        "argv": ["cargo", "test", "-p", "jiguang-cli", "--test", target, *map(str, cargo_args(case))],
        "after_write": f"crates/jiguang-cli/tests/{target}.rs",
    }


def run_case(subject, mode, case, binary):
    prepare(subject, case)
    repo = case / "workspace"
    subprocess.run(
        ["git", "apply", str(BENCH / "frozen" / f"gpt-{subject}.diff")], cwd=repo, check=True,
    )
    check = regression(subject, case)
    path = repo / check["after_write"]
    contents = path.read_text()
    path.unlink()
    script = case / "fake.json"
    script.write_text(json.dumps([
        turn("write_file", path=check["after_write"], contents=contents, expected_sha256=None),
        {"action": "needs_input", "message": "End the observation replay here."},
    ]))
    if mode == "control":
        del check["after_write"]
    prefix = [binary, "--workspace", repo, "--data-dir", case / "state"]
    run = subprocess.run(
        [*prefix, "run", "Replay the frozen regression write.", "--fake-script", script,
         "--accept", json.dumps(check), "--timeout", "160"],
        cwd=repo, capture_output=True, text=True, timeout=170,
    )
    assert run.returncode == 1, (run.stdout, run.stderr)
    (case / "run.log").write_text(run.stdout + run.stderr)
    output = subprocess.check_output([*prefix, "status", "--events"], cwd=repo, text=True)
    (case / "events.jsonl").write_text(output)
    assert path.read_text() == contents
    events = [json.loads(line) for line in output.splitlines()]
    first_request, second_request = [row["seq"] for row in events if row["kind"] == "model_started"]
    started = [row for row in events if row["kind"] == "tool_started"]
    results = {row["execution_id"]: row for row in events if row["kind"] == "tool_finished"}
    write = results[started[0]["intent"]["execution_id"]]
    assert write["result"]["status"] == "ok"
    assert events[-1]["report"]["outcome"] == "needs_input"
    proof = None
    check_seq = None
    if mode == "early":
        check_call = started[1]["intent"]
        assert check_call["call"] == {"tool": "verify", "criterion_id": "regression"}
        assert "replay" not in check_call
        observed = results[check_call["execution_id"]]
        check_seq = observed["seq"]
        assert first_request < write["seq"] < check_seq < second_request
        proof = observed["result"]["verification_evidence"]
        log = observed["result"]["output"]
        assert proof["argv"] == check["argv"]
        assert proof["exit_code"] != 0 and proof["after"] == proof["before"]
        assert DIAGNOSTICS[subject] in log, log
        assert subject != "search" or "--verify <JSON_ARGV>" in log, log
    else:
        assert len(started) == 1 and write["seq"] < second_request
    return {
        "case": subject, "mode": mode, "write_seq": write["seq"], "feedback_seq": check_seq,
        "next_request_seq": second_request, "exit_code": proof and proof["exit_code"],
        "diagnostic": DIAGNOSTICS[subject] if proof else None,
        "terminal": "needs_input",
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(mode=0o700)
    records = [
        run_case(subject, mode, args.out.resolve() / f"{subject}-{mode}", args.binary.resolve())
        for subject in REGRESSIONS for mode in ("control", "early")
    ]
    print(json.dumps(records, indent=2))
