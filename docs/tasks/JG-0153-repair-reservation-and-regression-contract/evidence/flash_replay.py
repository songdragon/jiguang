#!/usr/bin/env python3
"""Replay the metered Flash regression build failure through the CLI on loopback."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess


TASKS = Path(__file__).resolve().parents[2]
source = TASKS / "JG-0150-cold-first-edit-evidence/evidence/replay.py"
spec = spec_from_file_location("first_write", source)
prior = module_from_spec(spec)
spec.loader.exec_module(prior)
ARCHIVE = TASKS / "JG-0152-action-and-fixture-evidence/evidence/official"
CASE = "deepseek-search"


def replies():
    ledger = ARCHIVE / CASE / "events.jsonl"
    rows = list(map(json.loads, ledger.read_text().splitlines()))
    recorded = prior.recorded_replies(ledger, 3)
    fourth_usage = [event["usage"] for event in rows if event["kind"] == "model_finished"][3]
    # Compact delivery normalizes create_file to write_file before recording it.
    created = next(item["call"] for event in rows for item in event.get("calls", [])
                   if item.get("call", {}).get("tool") == "write_file")
    recorded.append(([prior.call("create_file", "replay-regression", path=created["path"],
                                 contents=created["contents"])], fourth_usage))
    recorded.append(([prior.call("request_input", "captured", message="Captured the repair request.")],
                     {"input_tokens": 3000, "output_tokens": 40}))
    return recorded


def trial(binary, directory, cap, cached_target):
    manifest = json.loads((ARCHIVE / "manifest.json").read_text())
    settings = next(case for case in manifest["cases"] if case["case"] == CASE)
    budget = manifest["budget"] | {"max-tokens": cap, "max-steps": 5}
    prior.matrix.prepare_one("search", "deepseek", directory)
    if cached_target is not None:
        (directory / "target").symlink_to(cached_target, target_is_directory=True)
    workspace = directory / "workspace"
    criteria = json.loads((directory / "registered-criteria.json").read_text())
    options = [item for check in criteria for item in ("--accept", json.dumps(check))]
    caps = [item for key, value in budget.items() for item in (f"--{key}", str(value))]
    cli = [binary, "--workspace", workspace, "--data-dir", directory / "state"]
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG153_REPLAY_KEY"] = "loopback"
    with prior.ProtocolFixture() as server:
        server.RequestHandlerClass = prior.MeteredHandler
        server.outputs = replies()
        binding = prior.connection("deepseek", "deepseek-flash", server.endpoint("messages"),
                                   "messages", "enabled")
        command = [*cli, "run", (directory / "task.txt").read_text(), *binding,
                   "--profile", settings["profile"], "--api-key-env", "JG153_REPLAY_KEY",
                   *options, *caps, "--format-on-closeout", "format", "--allow-command",
                   json.dumps(settings["formatter"]), "--review-before-completion"]
        with (directory / "replay.log").open("x") as log:
            subprocess.run(command, cwd=workspace, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=420)
        requests = server.requests.copy()
    events = [json.loads(line) for line in subprocess.check_output(
        [*cli, "status", "--events"], cwd=workspace, env=env, text=True).splitlines()]
    report = events[-1]["report"]
    if len(requests) == 5:
        (directory / "repair-request.json").write_text(json.dumps(requests[-1][0], ensure_ascii=False))
    return {"request_bytes": [size for _, size in requests], "outcome": report["outcome"],
            "known_tokens": report["known_tokens"], "message": report["message"],
            "missing": report["missing_criteria"],
            "reservations": [row["token_reservation"] for row in events if row["kind"] == "model_started"]}


def repair_facts(directory):
    request = json.loads((directory / "repair-request.json").read_text())
    for message in request["messages"]:
        for block in message["content"]:
            text = block.get("text", "")
            if text.startswith("{"):
                facts = json.loads(text)
                if "source_observation" in facts:
                    return facts, request
    raise ValueError("Repair evidence is missing from the fifth request.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "out", "cached-target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(),
                            required=name != "cached-target")
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    full = trial(args.baseline, args.out / "roomy", 40000, args.cached_target)
    assert full["outcome"] == "needs_input", full
    actual = json.loads((ARCHIVE / CASE / "receipt.json").read_text())
    known = actual["ledger"]["report"]["known_tokens"]
    before = full["reservations"][-1]["input"]["tokens"]
    # Loopback uses the generic byte estimate. Make the full request just miss that gate.
    cap = known + before + 1024 - 80
    short = trial(args.baseline, args.out / "prior", cap, args.cached_target)
    assert short["outcome"] == "budget_exhausted" and short["known_tokens"] == known, short
    after = trial(args.candidate, args.out / "after", cap, args.cached_target)
    assert after["outcome"] == "needs_input" and len(after["request_bytes"]) == 5, after
    too_small = known + after["reservations"][-1]["input"]["tokens"] + 1024 - 80
    stopped = trial(args.candidate, args.out / "small", too_small, args.cached_target)
    assert stopped["outcome"] == "budget_exhausted" and stopped["known_tokens"] == known, stopped
    before_facts, before_wire = repair_facts(args.out / "roomy")
    after_facts, after_wire = repair_facts(args.out / "after")
    removed = sorted(before_facts.keys() - after_facts.keys())
    assert removed and all(before_facts[key] in (None, "") for key in removed)
    retained = list(after_facts)
    for key in retained:
        if key == "observed_fake_fixture" and before_facts[key] != after_facts[key]:
            before_fixture, after_fixture = before_facts[key], after_facts[key]
            new_launch, new_sample = after_fixture["contract"].split("\n", 1)
            assert "CARGO_BIN_EXE_jiguang" in new_launch and "--data-dir" in new_launch
            assert before_fixture["path"] == after_fixture["path"]
            assert json.loads(before_fixture["contract"].split("\n", 1)[1]) == json.loads(new_sample)
            continue
        before_value = json.dumps(before_facts[key]).replace(str(args.out / "roomy"), "CASE")
        after_value = json.dumps(after_facts[key]).replace(str(args.out / "after"), "CASE")
        assert before_value == after_value, key
    assert "jiguang_cli" in after_facts["untrusted_diagnostic"] and "regression" in after["missing"]
    assert before_wire["tools"] == after_wire["tools"] and before_wire["thinking"] == after_wire["thinking"]
    flash_cap = 26000
    # Official Flash uses ceil(encoded bytes / 2) + 128 for these prepared requests.
    flash_required = [(row["request_bytes"][-1] + 1) // 2 + 128 + 1024 for row in (full, after)]
    assert flash_required[1] <= flash_cap - known < flash_required[0], flash_required
    print(json.dumps(dict(loopback_cap=cap, roomy=full, prior=short, candidate=after,
                          below_candidate_cap=too_small, candidate_stopped=stopped, removed=removed,
                          flash_recomputed=dict(balance=flash_cap-known, before=flash_required[0],
                                                after=flash_required[1]), retained=retained),
                     ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
