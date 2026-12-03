#!/usr/bin/env python3
"""Compare the Flash storage edit and GPT post-repair review from recorded stops."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
PRIOR = TASKS / "JG-0172-preserve-first-edit-evidence/evidence/replay.py"
spec = spec_from_file_location("prior", PRIOR)
prior = module_from_spec(spec)
spec.loader.exec_module(prior)


def relocate(text, out, name):
    text = text.replace(f"/private/tmp/jg179/cold-events/{name}", str(out))
    text = text.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(prior.ROOT))
    return text.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)


def seed_flash(out):
    prior.builder.checkpoint.prior.bench.prepare("events", out)
    text = (HERE / "cold-events/deepseek-events/events.jsonl").read_text()
    rows = list(map(json.loads, relocate(text, out, "deepseek-events").splitlines()))
    last = rows[-1]
    assert last["report"]["outcome"] == "needs_input"
    pending = [r for r in rows if r["kind"] == "model_started" and r["attempt"] == 2]
    second, = pending
    seq = second["seq"]
    prefix = [row for row in rows if row["seq"] < seq]
    last["seq"] = seq
    last["at_ms"] = prefix[-1]["at_ms"]
    stopped = next(r for r in rows if r["seq"] == seq + 1)
    last["report"]["known_tokens"] -= sum(stopped["usage"].values())
    last["report"]["steps"] -= 1
    prefix[1]["run"]["budget"]["steps"] = last["report"]["steps"] + 1
    for row in prefix:
        if row["kind"] == "tool_batch_accepted":
            row.pop("assistant_replay", None)
            for call in row["calls"]:
                call.pop("replay", None)
        if row["kind"] == "tool_started":
            row["intent"].pop("replay", None)
    seed_file = out / "seed.jsonl"
    seed_file.write_text("".join(json.dumps(row) + "\n" for row in [*prefix, last]))
    prior.builder.checkpoint.install_cli_checkpoint(out, seed_file)


def seed_gpt(out):
    prior.builder.checkpoint.prior.bench.prepare("events", out)
    followup = HERE / "gpt-followup"
    patch = followup / "candidate.diff"
    grade = json.loads((followup / "grade.json").read_text())
    assert grade["pass"] and sha256(patch.read_bytes()).hexdigest() == grade["patch_sha256"]
    subprocess.run(["git", "apply", patch], cwd=out / "workspace", check=True)
    cold = (HERE / "cold-events/openai-events/events.jsonl").read_text()
    tail = (followup / "events.jsonl").read_text()
    rows = list(map(json.loads, relocate(cold + tail, out, "openai-events").splitlines()))
    rows = [row for row in rows if row["seq"] <= 144]
    assert rows[-1]["seq"] == 144 and not rows[-1]["report"]["missing_criteria"]
    run = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
    run["budget"]["steps"] = rows[-1]["report"]["steps"] + 1
    seed_file = out / "seed.jsonl"
    seed_file.write_text("".join(json.dumps(row) + "\n" for row in rows))
    prior.builder.checkpoint.install_cli_checkpoint(out, seed_file)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", required=True, type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    baseline = args.out / "baseline"
    baseline.mkdir(parents=True)
    archive = args.out / "source.tar"
    with archive.open("wb") as file:
        subprocess.run(["git", "archive", "535ff90", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=prior.ROOT, stdout=file, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(baseline, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {"flash_storage": {}, "gpt_review": {}}
    for label, tree in (("before", baseline), ("after", prior.ROOT)):
        binary = prior.builder.build(tree, args.out / f"{label}-package", args.target, fixture)
        for case_name, seed, tokens, tools in (
            ("flash_storage", seed_flash, "10600", "20"),
            ("gpt_review", seed_gpt, "8700", "12"),
        ):
            case = args.out / f"{case_name}-{label}"
            seed(case)
            response = subprocess.check_output([binary, case, "1", tokens, tools], text=True, timeout=120)
            results[case_name][label] = json.loads(response)
    print(json.dumps(results, indent=2))
    before, after = (results["flash_storage"][label]["wire_facts"] for label in ("before", "after"))
    assert before["requires_new_method_calls"]
    assert after["allows_unwired_public_method"] and not after["requires_new_method_calls"]
    assert after["has_read_only_dependency_caller"] and not before["has_read_only_dependency_caller"]
    assert all(facts["includes_new_method_body_guidance"] for facts in (before, after))
    assert before["tools"] == after["tools"] == [
        {"name": "request_input", "paths": None},
        {"name": "edit_file", "paths": ["crates/jiguang-platform/src/storage/sqlite.rs"]},
    ]
    assert after["thinking"] == "disabled"
    assert before["source"] == after["source"] and any(
        row["shows_storage_boundary"] and row["shows_storage_declaration"] for row in after["source"]
    )
    before, after = (results["gpt_review"][label] for label in ("before", "after"))
    assert before["outcome"] == "budget_exhausted" and before["fixture_request_bytes"] is None, before
    reservation = after["reservation"]
    assert reservation["input"]["method"] == "receipt_calibrated", after
    assert reservation["input"]["tokens"] + reservation["output_tokens"] <= 8700, after
    assert after["wire_facts"]["tools"] == [], after
    assert after["wire_facts"]["complete_diff_bytes"] >= 12000, after
    assert after["wire_facts"]["verified_check_count"] == 5, after


if __name__ == "__main__":
    main()
