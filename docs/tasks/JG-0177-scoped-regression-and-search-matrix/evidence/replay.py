#!/usr/bin/env python3
"""Render the next request from the archived clean-tree candidate ledgers."""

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


def seed(out, name):
    prior.builder.checkpoint.prior.bench.prepare("search", out)
    saved = HERE / "cold-search" / name
    patch = saved / "candidate.diff"
    grade = json.loads((saved / "grade.json").read_text())
    assert sha256(patch.read_bytes()).hexdigest() == grade["patch_sha256"]
    repo = out / "workspace"
    if patch.read_text().strip():
        subprocess.run(["git", "apply", patch], cwd=repo, check=True)
    text = (saved / "events.jsonl").read_text()
    text = text.replace(f"/private/tmp/jg177/cold-search/{name}", str(out))
    text = text.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(prior.ROOT))
    text = text.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    rows = list(map(json.loads, text.splitlines()))
    run = rows[1]["run"]
    last = rows[-1]
    remaining = run["budget"]["tokens"] - last["report"]["known_tokens"]
    if name == "deepseek-search":
        # Reuse the stopped run before its fifth request, which asked for source.
        fifth = next(row for row in rows if row["kind"] == "model_started" and row["attempt"] == 5)
        usage = next(row["usage"] for row in rows if row["seq"] == fifth["seq"] + 1)
        used = sum(usage.values())
        remaining += used
        prefix = [row for row in rows if row["seq"] < fifth["seq"]]
        last["seq"] = fifth["seq"]
        last["at_ms"] = prefix[-1]["at_ms"]
        last["report"]["known_tokens"] -= used
        last["report"]["steps"] -= 1
        rows = [*prefix, last]
        for row in rows:
            if row["kind"] == "tool_batch_accepted":
                row.pop("assistant_replay", None)
                for call in row["calls"]:
                    call.pop("replay", None)
            if row["kind"] == "tool_started":
                row["intent"].pop("replay", None)
    run["budget"]["steps"] = last["report"]["steps"] + 1
    seed_file = out / "seed.jsonl"
    seed_file.write_text("".join(json.dumps(row) + "\n" for row in rows))
    prior.builder.checkpoint.install_cli_checkpoint(out, seed_file)
    return remaining, run["budget"]["tools"] - last["report"]["tools"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", required=True, type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    baseline = args.out / "baseline"
    baseline.mkdir(parents=True)
    archive = args.out / "source.tar"
    with archive.open("wb") as file:
        subprocess.run(["git", "archive", "87ab54a", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=prior.ROOT, stdout=file, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(baseline, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, tree in (("before", baseline), ("after", prior.ROOT)):
        binary = prior.builder.build(tree, args.out / f"{label}-package", args.target, fixture)
        for name in ("openai-search", "deepseek-search"):
            case = args.out / f"{name}-{label}"
            budget = seed(case, name)
            result = subprocess.check_output([binary, case, "1", *map(str, budget)], text=True, timeout=140)
            results.setdefault(name, {})[label] = json.loads(result)
    print(json.dumps(results, indent=2))
    before, after = (results["openai-search"][label] for label in ("before", "after"))
    assert before["outcome"] == "budget_exhausted" and before["fixture_request_bytes"] is None, before
    reservation = after["reservation"]
    assert after["wire_facts"]["tools"] == [], after
    assert reservation["input"]["method"] == "receipt_calibrated", after
    assert reservation["input"]["tokens"] + reservation["output_tokens"] <= 6416, after


if __name__ == "__main__":
    main()
