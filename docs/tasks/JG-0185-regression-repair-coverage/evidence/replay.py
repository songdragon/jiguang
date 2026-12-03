#!/usr/bin/env python3
"""Measure visible Rust source and edit scope on the two recorded search failures."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PRIOR = TASKS / "JG-0184-metered-output-retry/evidence"
spec = spec_from_file_location("earlier", PRIOR / "replay.py")
earlier = module_from_spec(spec)
spec.loader.exec_module(earlier)
BUILDER, ROOT = earlier.BUILDER, earlier.ROOT
TEST = "crates/jiguang-cli/tests/search_preview.rs"


def seed(case, model):
    BUILDER.checkpoint.prior.bench.prepare("search", case)
    subprocess.run(["git", "apply", PRIOR / f"{model}-candidate.diff"],
                   cwd=case / "workspace", check=True)
    cold_name = "deepseek-search" if model == "flash" else "glm-search"
    tape = (earlier.COLD / cold_name / "events.jsonl").read_text()
    if model == "flash":
        tape += (earlier.FIRST_REPAIR / "flash-search/events.jsonl").read_text()
    tape += (earlier.LAST_REPAIR / model / "events.jsonl").read_text()
    tape += (PRIOR / f"{model}-events.jsonl").read_text()
    for original in (f"/private/tmp/jg177/cold-search/{cold_name}",
                     "/private/tmp/jg183/flash-checkpoint"):
        tape = tape.replace(original, str(case))
    tape = tape.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    tape = tape.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    rows = list(map(json.loads, tape.splitlines()))
    assert [row["seq"] for row in rows] == list(range(1, len(rows) + 1))
    final = rows[-1]["report"]
    assert "regression" in final["missing_criteria"]
    last = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
    last["budget"]["steps"] = final["steps"] + 1
    seed_path = case / "seed.jsonl"
    seed_path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    BUILDER.checkpoint.install_cli_checkpoint(case, seed_path)


def measure(out, target):
    baseline = out / "baseline"
    baseline.mkdir(parents=True)
    archive = out / "source.tar"
    with archive.open("wb") as stream:
        subprocess.run(["git", "archive", "53ddbfb", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=stream, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(baseline, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, tree in (("before", baseline), ("after", ROOT)):
        binary = BUILDER.build(tree, out / f"{label}-package", target, fixture)
        results[label] = {}
        for model, budget in (("flash", "14200"), ("glm", "21000")):
            case = out / f"{label}-{model}"
            seed(case, model)
            reply = subprocess.check_output([binary, case, "1", budget, "24"], text=True, timeout=120)
            results[label][model] = json.loads(reply)
    for model in ("flash", "glm"):
        before, after = (results[label][model] for label in ("before", "after"))
        wire = after["wire_facts"]
        assert {"name": "edit_file", "paths": [TEST]} in wire["tools"], wire
        assert len(wire["source"]) == 1 and wire["source"][0]["version_id"], wire
        coverage = wire["source"][0]["line_coverage"]
        if model == "flash":
            assert coverage == list(range(355, 374)), wire
            assert before["wire_facts"]["has_two_run_fixture_contract"], before
            assert not wire["has_two_run_fixture_contract"], after
            assert before["fixture_request_bytes"] - after["fixture_request_bytes"] >= 3000
        else:
            assert coverage == list(range(9, 140)), wire
            assert before["wire_facts"]["source"][0]["line_coverage"][-1] == 47, before
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target"):
        parser.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    print(json.dumps(measure(args.out, args.target), indent=2))


if __name__ == "__main__":
    main()
