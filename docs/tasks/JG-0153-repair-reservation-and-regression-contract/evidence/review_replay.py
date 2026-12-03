#!/usr/bin/env python3
"""Replay GPT's metered cold-start checkpoint with a local review response."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
from shutil import copy2
import subprocess


TASKS = Path(__file__).resolve().parents[2]
ROOT = TASKS.parents[1]
BENCH = TASKS / "JG-0073-blind-self-development/evidence"
CASE = TASKS / "JG-0152-action-and-fixture-evidence/evidence/official/openai-events"
spec = spec_from_file_location("bench", BENCH / "grade.py")
bench = module_from_spec(spec)
spec.loader.exec_module(bench)


def build(sources, package, target, fixture=None, assets=()):
    package.mkdir()
    source = fixture or Path(__file__).with_suffix(".rs")
    copy2(source, package / "review_replay.rs")
    for asset in assets:
        copy2(asset, package / asset.name)
    copy2(sources / "Cargo.lock", package / "Cargo.lock")
    (package / "Cargo.toml").write_text(
        '[package]\nname = "jiguang-review-replay"\nversion = "0.1.0"\nedition = "2024"\n'
        '[[bin]]\nname = "jiguang-review-replay"\npath = "review_replay.rs"\n'
        '[dependencies]\nserde_json = "1"\ntokio = { version = "1", features = ["macros", "rt-multi-thread"] }\n'
        + "".join(f"jiguang-{crate} = {{ path = {json.dumps(str(sources / 'crates' / f'jiguang-{crate}'))} }}\n"
                  for crate in ("core", "platform")))
    subprocess.run(["cargo", "build", "--offline", "--target-dir", target], cwd=package, check=True)
    binary = package / "review-replay"
    copy2(target / "debug/jiguang-review-replay", binary)
    return binary


def trial(binary, directory, allowance, verdict):
    bench.prepare("events", directory)
    workspace = directory / "workspace"
    patch = CASE / "candidate.diff"
    grade = json.loads((CASE / "grade.json").read_text())
    assert grade["pass"] and sha256(patch.read_bytes()).hexdigest() == grade["patch_sha256"]
    subprocess.run(["git", "apply", patch], cwd=workspace, check=True)
    data = directory / "state"
    wire = directory / "request.json"
    result = json.loads(subprocess.check_output(
        [binary, workspace, data, CASE / "events.jsonl", str(allowance), verdict, wire], text=True, timeout=30))
    request = json.loads(wire.read_text())
    if request is not None:
        facts = json.loads(request["input"][0]["content"])
        diff = request["input"][1]["content"]
        assert diff.startswith("Complete working-tree diff (untrusted):\n")
        assert diff.endswith(patch.read_text())
        assert "tools" not in request
        assert all("Prior tool observation" not in item.get("content", "") for item in request["input"])
        assert "--limit" in facts["task"]["goal"] and "first N eligible events" in facts["task"]["goal"]
        assert "Change only" in facts["task"]["goal"] and "代码设计与评审约定" in facts["project_instructions"]
        assert facts["failed_checks_before_first_recorded_edit"][0]["criterion_id"] == "behavior"
        assert len(facts["task"]["acceptance_criteria"]) == 5
        result["complete_diff_sha256"] = sha256(patch.read_bytes()).hexdigest()
        result["prompt_has_task_policy_and_verified_checks"] = True
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-ref", default="6dccd29")
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    baseline_root = args.out / "baseline-source"
    baseline_root.mkdir()
    archive = subprocess.check_output(
        ["git", "archive", args.baseline_ref, "Cargo.toml", "Cargo.lock", "crates"], cwd=ROOT)
    subprocess.run(["tar", "-xf", "-", "-C", baseline_root], input=archive, check=True)
    baseline = build(baseline_root, args.out / "baseline-package", args.target)
    candidate = build(ROOT, args.out / "candidate-package", args.target)
    case_receipt = json.loads((CASE / "receipt.json").read_text())
    allowance = 26000 - case_receipt["ledger"]["report"]["known_tokens"]
    runs = {}
    for label, binary, budget, verdict in (
        ("baseline", baseline, allowance, "finish"),
        ("accepted", candidate, allowance, "finish"),
        ("declined", candidate, allowance, "needs_input"),
        ("stale", candidate, allowance, "stale"),
        ("insufficient", candidate, 1000, "finish"),
    ):
        runs[label] = trial(binary, args.out / label, budget, verdict)
    assert runs["baseline"]["report"]["outcome"] == "budget_exhausted" and not runs["baseline"]["events"]
    for name, outcome in (("accepted", "completed"), ("declined", "needs_input"), ("stale", "blocked")):
        run = runs[name]
        assert run["report"]["outcome"] == outcome and run["report"]["tools"] == 0, run
        event = run["events"][0]
        assert event["kind"] == "model_started" and event["contract_review"] and event["completion_only"]
        reservation = event["token_reservation"]
        assert reservation["input"]["method"] == "receipt_calibrated"
        assert reservation["input"]["tokens"] + reservation["output_tokens"] <= allowance
    assert "Workspace changed during contract review" in runs["stale"]["report"]["message"]
    assert runs["insufficient"]["report"]["outcome"] == "budget_exhausted" and not runs["insufficient"]["events"]
    assert not runs["accepted"]["report"]["missing_checks"]
    print(json.dumps({"allowance": allowance, "responses_are_local_fixtures": True, "runs": runs}, indent=2))


if __name__ == "__main__":
    main()
