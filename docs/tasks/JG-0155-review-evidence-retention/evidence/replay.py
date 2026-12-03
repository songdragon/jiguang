#!/usr/bin/env python3
"""Compare the old and new review prompts over the same archived candidate."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True

TASKS = Path(__file__).resolve().parents[2]
SOURCES = TASKS / "JG-0154-review-finding-continuation/evidence"
spec = spec_from_file_location("continuation", SOURCES / "replay.py")
continuation = module_from_spec(spec)
spec.loader.exec_module(continuation)
prior = continuation.prior
CASE = SOURCES / "support-official/gpt"
PATCH = CASE / "candidate.diff"
ALLOWANCE = 11943


def prepare(directory, check_target=None):
    prior.bench.prepare("events", directory)
    if check_target:
        (directory / "target").symlink_to(check_target, target_is_directory=True)
    subprocess.run(["git", "apply", PATCH], cwd=directory / "workspace", check=True)
    rows = [
        json.loads(row)
        for tape in (prior.CASE / "events.jsonl", SOURCES / "gpt-official-events.jsonl", CASE / "events.jsonl")
        for row in tape.read_text().splitlines()
    ]
    assert [row["seq"] for row in rows] == list(range(1, 174))
    assert rows[170]["kind"] == "model_started" and rows[170]["completion_only"]
    settled = rows[-1]
    settled["seq"] = 171
    settled["report"].update(steps=3, known_tokens=24000 - ALLOWANCE,
                             message="Replay boundary before the recorded final review.")
    tape = "\n".join(json.dumps(row, ensure_ascii=False) for row in [*rows[:170], settled])
    tape = (tape.replace("/private/tmp/jg152/official/openai-events", str(directory))
                .replace("/private/tmp/jg157/gpt", str(directory))
                .replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(prior.ROOT))
                .replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable))
    seed = directory / "seed.jsonl"
    seed.write_text(tape + "\n")
    return seed


def trial(binary, directory, budget, verdict):
    seed = prepare(directory)
    wire = directory / "request.json"
    result = json.loads(subprocess.check_output(
        [binary, directory / "workspace", directory / "state", seed, str(budget), verdict, wire],
        text=True, timeout=30))
    request = json.loads(wire.read_text())
    if request is None:
        return result
    content = "\n".join(item["content"] for item in request["input"]
                        if isinstance(item.get("content"), str))
    task = json.loads(request["input"][0]["content"])
    observed = task["failed_checks_before_first_recorded_edit"]
    result["wire"] = {
        "pre_edit_behavior_failure": any(row["criterion_id"] == "behavior"
                                         and row["evidence"]["exit_code"] != 0 for row in observed),
        "has_tools": bool(request.get("tools")),
        "main_source": "Current source (untrusted): crates/jiguang-cli/src/main.rs," in content,
        "fixture_source": "Current source (untrusted): crates/jiguang-cli/tests/completion_contract.rs," in content,
        "main_diff": "--- a/crates/jiguang-cli/src/main.rs" in content,
        "all_changed_lines": content_has_changed_lines(content),
    }
    return result


def content_has_changed_lines(content):
    # Per-file order matters when two files contain the same changed line.
    for patch in PATCH.read_text().split("diff --git ")[1:]:
        header, _, body = patch.partition("\n")
        _, sep, payload = content.partition("diff --git " + header + "\n")
        if not sep:
            return False
        current_lines = iter(payload.split("diff --git ", 1)[0].splitlines())
        for line in body.splitlines():
            if line.startswith(("+", "-")) and not any(current == line for current in current_lines):
                return False
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--target", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--baseline-only", action="store_true")
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    source = args.out / "baseline-source"
    source.mkdir()
    archive = subprocess.check_output(
        ["git", "archive", "e0fe959", "Cargo.toml", "Cargo.lock", "crates"], cwd=prior.ROOT)
    subprocess.run(["tar", "-xf", "-", "-C", source], input=archive, check=True)
    baseline = prior.build(source, args.out / "baseline-package", args.target)
    grade = json.loads((CASE / "grade.json").read_text())
    assert grade["pass"] and sha256(PATCH.read_bytes()).hexdigest() == grade["patch_sha256"]
    runs = {"baseline": trial(baseline, args.out / "baseline", ALLOWANCE, "needs_input")}
    assert runs["baseline"]["report"]["outcome"] == "needs_input", runs["baseline"]
    assert not runs["baseline"]["wire"]["all_changed_lines"]
    assert not runs["baseline"]["wire"]["main_source"]
    assert not runs["baseline"]["wire"]["fixture_source"]
    if not args.baseline_only:
        candidate = prior.build(prior.ROOT, args.out / "candidate-package", args.target)
        for label, budget, verdict, outcome in (
            ("accepted", ALLOWANCE, "finish", "completed"),
            ("declined", ALLOWANCE, "needs_input", "needs_input"),
            ("stale", ALLOWANCE, "stale", "blocked"),
            ("insufficient", 1000, "finish", "budget_exhausted"),
        ):
            result = trial(candidate, args.out / label, budget, verdict)
            runs[label] = result
            assert result["report"]["outcome"] == outcome, result
            if label == "insufficient":
                assert "wire" not in result and not result["events"]
                continue
            assert result["wire"] == dict(pre_edit_behavior_failure=True, has_tools=False,
                                          main_source=True, fixture_source=True,
                                          main_diff=True, all_changed_lines=True), result
            model = result["events"][0]
            assert model["contract_review"] and model["completion_only"]
            reservation = model["token_reservation"]
            assert reservation["input"]["tokens"] + reservation["output_tokens"] <= budget
        assert "Workspace changed during contract review" in runs["stale"]["report"]["message"]
    print(json.dumps({"allowance": ALLOWANCE, "patch_sha256": grade["patch_sha256"],
                      "response_fixture": True, "runs": runs}, indent=2))


if __name__ == "__main__":
    main()
