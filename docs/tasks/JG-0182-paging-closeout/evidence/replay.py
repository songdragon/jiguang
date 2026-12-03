#!/usr/bin/env python3
"""Replay the Flash paging quality handoff on the recorded post-regression state."""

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
PRIOR = TASKS / "JG-0181-paging-quality/evidence"
spec = spec_from_file_location("prior", PRIOR / "replay.py")
prior = module_from_spec(spec)
spec.loader.exec_module(prior)
ROOT = prior.ROOT
BUILDER = prior.BUILDER
COLD = prior.previous.PRIOR
WIRING = prior.PREVIOUS


def seed(case):
    BUILDER.checkpoint.prior.bench.prepare("events", case)
    subprocess.run(["git", "apply", HERE / "flash-before-quality.diff"],
                   cwd=case / "workspace", check=True)
    paths = (
        COLD / "cold-events/deepseek-events/events.jsonl",
        COLD / "flash-followup/events.jsonl",
        WIRING / "flash/original-remaining.jsonl",
        WIRING / "flash/quality-probe.jsonl",
        PRIOR / "flash-followups.jsonl",
        PRIOR / "flash-regression.jsonl",
        HERE / "flash-fixture.jsonl",
        HERE / "flash-quality-preflight.jsonl",
    )
    tape = "".join(path.read_text() for path in paths)
    rows = list(map(json.loads, tape.splitlines()))
    assert [row["seq"] for row in rows] == list(range(1, rows[-1]["seq"] + 1))
    assert rows[-1]["report"]["missing_criteria"] == ["format", "quality"]
    assert rows[-1]["report"]["steps"] == 0
    path = case / "seed.jsonl"
    path.write_text(prior.previous.prior.relocate(tape, case, "deepseek-events"))
    BUILDER.checkpoint.install_cli_checkpoint(case, path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", required=True, type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    baseline = args.out / "baseline"
    baseline.mkdir(parents=True)
    archive = args.out / "source.tar"
    with archive.open("wb") as file:
        subprocess.run(["git", "archive", "57d1efa", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=file, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(baseline, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, source in (("before", baseline), ("after", ROOT)):
        binary = BUILDER.build(source, args.out / f"{label}-package", args.target, fixture)
        case = args.out / label
        seed(case)
        result = subprocess.check_output([binary, case, "1", "10900", "24"],
                                         text=True, timeout=120)
        results[label] = json.loads(result)
    print(json.dumps(results, indent=2), flush=True)
    before, after = results["before"], results["after"]
    assert before["reservation"] is None, before
    assert after["reservation"] is not None, after
    assert after["wire_facts"]["thinking"] == "disabled", after
    assert {row["path"] for row in after["wire_facts"]["source"]} == {
        "crates/jiguang-cli/src/inspection.rs", "crates/jiguang-cli/src/commands.rs",
    }, after


if __name__ == "__main__":
    main()
