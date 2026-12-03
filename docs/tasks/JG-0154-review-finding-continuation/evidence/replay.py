#!/usr/bin/env python3
"""Resume an archived review checkpoint with a local model and actual CLI checks."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import sqlite3
import subprocess


TASKS = Path(__file__).resolve().parents[2]
source = TASKS / "JG-0153-repair-reservation-and-regression-contract/evidence/review_replay.py"
spec = spec_from_file_location("checkpoint_replay", source)
prior = module_from_spec(spec)
spec.loader.exec_module(prior)

REGRESSION = "crates/jiguang-cli/tests/event_pages.rs"
OLD_CASE = "/private/tmp/jg152/official/openai-events"


def prepare(directory, target):
    prior.bench.prepare("events", directory)
    if target:
        (directory / "target").symlink_to(target, target_is_directory=True)
    subprocess.run(["git", "apply", prior.CASE / "candidate.diff"], cwd=directory / "workspace", check=True)
    tape = (prior.CASE / "events.jsonl").read_text()
    assert OLD_CASE in tape
    seed = directory / "seed.jsonl"
    seed.write_text(tape.replace(OLD_CASE, str(directory)))
    return seed


def trial(binary, directory, events, label, tokens, steps):
    out = directory / f"{label}.jsonl"
    result = json.loads(subprocess.check_output(
        [binary, directory, events, out, label, str(tokens), str(steps)], text=True, timeout=420))
    original = events.read_text().splitlines()
    rows = out.read_text().splitlines()
    assert rows[:len(original)] == original
    result["events"] = list(map(json.loads, rows[len(original):]))
    return result, out


def install_cli_checkpoint(directory, seed):
    state = directory / "state" / sha256(os.fsencode((directory / "workspace").resolve())).hexdigest()
    state.mkdir(parents=True)
    tape = seed.read_text().splitlines()
    rows = list(map(json.loads, tape))
    last = rows[-1]
    with sqlite3.connect(state / "tasks.sqlite3") as database:
        database.executescript((prior.ROOT / "crates/jiguang-platform/migrations/001_events.sql").read_text())
        database.execute("INSERT INTO tasks VALUES (?,?,?)", (last["task_id"], last["seq"], last["at_ms"]))
        database.executemany("INSERT INTO events VALUES (?,?,?)",
                             [(row["task_id"], row["seq"], raw) for row, raw in zip(rows, tape, strict=True)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target", "cached-check-target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=name != "cached-check-target")
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    fixture = Path(__file__).with_suffix(".rs")
    binary = prior.build(prior.ROOT, args.out / "harness", args.target, fixture,
                         (fixture.with_name("regression-fixture.txt"),))
    directory = args.out / "event-pages"
    seed = prepare(directory, args.cached_check_target)
    review, finding_tape = trial(binary, directory, seed, "review", 6565, 1)
    assert review["report"]["outcome"] == "budget_exhausted" and review["request_count"] == 1, review
    finding, = (event for event in review["events"] if event["kind"] == "review_repair_requested")
    assert finding["criterion_id"] == "regression"
    outcomes = {"review": review}
    for label, witness, steps in (("wrong-path", "only a file", 1), ("stale-version", "file version", 1),
                                  ("outside-read", "Only paths offered", 2), ("support-edit", "only a file", 2)):
        failed, _ = trial(binary, directory, finding_tape, label, 28000, steps)
        errors = [row["error"]["message"] for row in failed["events"] if row["kind"] == "model_finished" and row["error"]]
        assert len(errors) == 1 and witness.casefold() in errors[0].casefold(), failed
        assert all(row["intent"]["call"]["tool"] == "read_file" for row in failed["events"] if row["kind"] == "tool_started")
        outcomes[label] = failed
    budget, _ = trial(binary, directory, finding_tape, "budget", 16000, 1)
    request, = (event for event in budget["events"] if event["kind"] == "model_started")
    assert budget["report"]["outcome"] == "needs_input" and request["token_reservation"]["output_tokens"] == 2800, budget["report"]
    assert request["token_reservation"]["input"]["method"] == "encoded_bytes"
    outcomes["budget"] = budget
    repair, _ = trial(binary, directory, finding_tape, "repair", 28000, 3)
    assert repair["report"]["outcome"] == "completed", repair["report"]
    assert repair["request_count"] == 3 and repair["report"]["missing_checks"] == []
    model = [event for event in repair["events"] if event["kind"] == "model_started"]
    runs = [(row["intent"]["call"], row["seq"]) for row in repair["events"] if row["kind"] == "tool_started"]
    assert all(not event.get("contract_review", False) for event in model[:2]) and model[2]["contract_review"]
    edit, = (seq for call, seq in runs if call["tool"] == "edit_file" and call["path"] == REGRESSION)
    support = [call["path"] for call, seq in runs if model[0]["seq"] < seq < model[1]["seq"] and call["tool"] == "read_file"]
    assert support == ["crates/jiguang-cli/src/main.rs", "crates/jiguang-cli/tests/completion_contract.rs"]
    checks = [call["criterion_id"] for call, seq in runs if edit < seq < model[2]["seq"] and call["tool"] == "verify"]
    assert set(checks) == {"regression", "behavior", "compile", "format", "quality"}
    outcomes["repair"] = repair
    print(json.dumps(outcomes, indent=2))


if __name__ == "__main__":
    main()
