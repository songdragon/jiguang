#!/usr/bin/env python3
"""Replay the recorded search output limits with native serializers and local replies."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
COLD = TASKS / "JG-0177-scoped-regression-and-search-matrix/evidence/cold-search"
FIRST_REPAIR = TASKS / "JG-0178-repair-verified-search/evidence"
LAST_REPAIR = TASKS / "JG-0183-search-recovery/evidence"
spec = spec_from_file_location("earlier", LAST_REPAIR / "replay.py")
earlier = module_from_spec(spec)
spec.loader.exec_module(earlier)
BUILDER, ROOT = earlier.BUILDER, earlier.ROOT


def seed(case, model):
    candidate = LAST_REPAIR / model
    BUILDER.checkpoint.prior.bench.prepare("search", case)
    subprocess.run(["git", "apply", candidate / "candidate.diff"],
                   cwd=case / "workspace", check=True)
    cold_name = {"flash": "deepseek-search", "glm": "glm-search"}[model]
    tape = (COLD / cold_name / "events.jsonl").read_text()
    if model == "flash":
        tape += (FIRST_REPAIR / "flash-search/events.jsonl").read_text()
    tape += (candidate / "events.jsonl").read_text()
    for original in (f"/private/tmp/jg177/cold-search/{cold_name}",
                     "/private/tmp/jg183/flash-checkpoint"):
        tape = tape.replace(original, str(case))
    tape = tape.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    tape = tape.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    rows = list(map(json.loads, tape.splitlines()))
    assert [row["seq"] for row in rows] == list(range(1, len(rows) + 1))
    assert rows[-2]["kind"] == "model_finished" and rows[-2]["error"]["kind"] == "output_limit"
    last_run = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
    last_run["budget"]["steps"] = rows[-1]["report"]["steps"] + 1
    path = case / "seed.jsonl"
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    BUILDER.checkpoint.install_cli_checkpoint(case, path)


def measure(out, target):
    source = out / "baseline"
    source.mkdir(parents=True)
    archive = out / "source.tar"
    with archive.open("wb") as stream:
        subprocess.run(["git", "archive", "5b6ddc0", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=stream, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(source, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, tree in (("before", source), ("after", ROOT)):
        binary = BUILDER.build(tree, out / f"{label}-package", target, fixture)
        results[label] = {}
        for model, budget in (("flash", "13000"), ("glm", "18500")):
            case = out / f"{label}-{model}"
            seed(case, model)
            reply = subprocess.check_output([binary, case, "1", budget, "24"], text=True, timeout=120)
            results[label][model] = json.loads(reply)
    before, after = results["before"]["flash"], results["after"]["flash"]
    assert before["outcome"] == "budget_exhausted" and before["reservation"] is None, before
    assert after["reservation"]["input"]["method"] == "receipt_calibrated", after
    assert after["reservation"]["output_tokens"] >= 128, after
    facts = after["wire_facts"]
    assert facts["thinking"] == "disabled" and facts["tools"] == [], facts
    assert facts["complete_diff_bytes"] >= (LAST_REPAIR / "flash/candidate.diff").stat().st_size
    scope = results["after"]["glm"]["wire_facts"]
    assert len(scope["source"]) == 1 and scope["source"][0]["version_id"], scope
    target_path = "crates/jiguang-platform/src/tools.rs"
    assert scope["implementation_path"] == target_path
    assert {"name": "edit_file", "paths": [target_path]} in scope["tools"], scope
    before_glm, after_glm = results["before"]["glm"], results["after"]["glm"]
    assert before_glm["fixture_request_bytes"] - after_glm["fixture_request_bytes"] >= 3000
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target"):
        parser.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    print(json.dumps(measure(args.out, args.target), indent=2))


if __name__ == "__main__":
    main()
