#!/usr/bin/env python3
"""Replay a shifted caller against the recorded GLM paging lint, offline."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
PREVIOUS = TASKS / "JG-0180-cli-contract-cost/evidence"
spec = spec_from_file_location("previous", PREVIOUS / "replay.py")
previous = module_from_spec(spec)
spec.loader.exec_module(previous)
ROOT = previous.ROOT
BUILDER = previous.BUILDER


def seed(case):
    BUILDER.checkpoint.prior.bench.prepare("events", case)
    subprocess.run(
        ["git", "apply", PREVIOUS / "glm/wired-candidate.diff"],
        cwd=case / "workspace",
        check=True,
    )
    paths = (
        previous.PRIOR / "cold-events/glm-events/events.jsonl",
        *(PREVIOUS / "glm" / name for name in (
            "first-probe.jsonl", "second-probe.jsonl", "dependency-edit.jsonl", "wiring.jsonl",
        )),
        HERE / "glm-quality-preflight.jsonl",
    )
    tape = "".join(path.read_text() for path in paths)
    rows = list(map(json.loads, tape.splitlines()))
    assert [row["seq"] for row in rows] == list(range(1, 154))
    assert rows[-1]["report"]["steps"] == 0
    seed_file = case / "seed.jsonl"
    seed_file.write_text(previous.prior.relocate(tape, case, "glm-events"))
    BUILDER.checkpoint.install_cli_checkpoint(case, seed_file)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", required=True, type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    baseline = args.out / "baseline"
    baseline.mkdir(parents=True)
    archive = args.out / "source.tar"
    with archive.open("wb") as file:
        subprocess.run(["git", "archive", "8597928", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=file, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(baseline, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, source in (("before", baseline), ("after", ROOT)):
        binary = BUILDER.build(source, args.out / f"{label}-package", args.target, fixture)
        case = args.out / label
        seed(case)
        response = subprocess.check_output([binary, case, "1", "6400", "24"],
                                           text=True, timeout=120)
        results[label] = json.loads(response)
    print(json.dumps(results, indent=2), flush=True)
    before, after = results["before"], results["after"]
    scoped = [{"name": "edit_file", "paths": [
        "crates/jiguang-cli/src/inspection.rs",
        "crates/jiguang-cli/src/commands.rs",
    ]}]
    assert before["wire_facts"] is None or before["wire_facts"]["tools"] != scoped, before
    assert after["wire_facts"]["tools"] == scoped, after
    assert after["reservation"]["input"]["tokens"] + after["reservation"]["output_tokens"] <= 6400


if __name__ == "__main__":
    main()
