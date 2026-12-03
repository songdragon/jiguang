#!/usr/bin/env python3
"""Replay archived GLM delivery and Flash compiler repair at their remaining budgets."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PRIOR = TASKS / "JG-0175-finish-recorded-candidates/evidence/replay.py"
spec = spec_from_file_location("prior", PRIOR)
prior = module_from_spec(spec)
spec.loader.exec_module(prior)
ROOT = prior.first_edit.ROOT
HERE = Path(__file__).resolve().parent
FLASH_PRIOR = TASKS / "JG-0173-closed-loop-repairs/evidence"


def glm_delivery(binary, directory):
    prior.seed_glm_regression(directory, after_output_limit=True)
    result = subprocess.check_output([binary, directory, "1", "6347", "20"], text=True, timeout=140)
    return json.loads(result)


def flash_repair(binary, directory):
    prior.first_edit.seed(directory, "deepseek-search")
    repo = directory / "workspace"
    followup = FLASH_PRIOR / "flash-search-followup"
    patch = followup / "candidate.diff"
    subprocess.run(["git", "apply", patch], cwd=repo, check=True)
    initial = TASKS / "JG-0172-preserve-first-edit-evidence/evidence/live/flash-search"
    continuations = (initial, FLASH_PRIOR / "flash-search", followup)
    tape = "".join((stage / "events.jsonl").read_text() for stage in continuations)
    tape = tape.replace("/private/tmp/jg172/live-flash-search", str(directory))
    tape = tape.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    tape = tape.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    rows = list(map(json.loads, tape.splitlines()))
    last = rows[-1]
    assert last["seq"] == 86 and last["report"]["missing_criteria"]
    run = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
    run["budget"]["steps"] = last["report"]["steps"] + 1
    seed = directory / "seed.jsonl"
    with seed.open("a") as file:
        file.write("".join(json.dumps(row) + "\n" for row in rows))
    (directory / "state").rename(directory / "prefix-state")
    prior.first_edit.builder.checkpoint.install_cli_checkpoint(directory, seed)
    stderr = (HERE / "flash-search-compile.stderr").read_bytes()
    digest = sha256(stderr).hexdigest()
    check = rows[-2]["result"]["artifacts"]
    assert any(row["id"] == digest and row["bytes"] == len(stderr) for row in check)
    state = directory / "state" / sha256(bytes(repo.resolve())).hexdigest()
    artifacts = state / last["task_id"] / "artifacts"
    artifacts.mkdir(parents=True)
    (artifacts / digest).write_bytes(stderr)
    result = subprocess.check_output([binary, directory, "1", "5743", "15"], text=True, timeout=140)
    return json.loads(result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", required=True, type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    archive = subprocess.check_output(
        ["git", "archive", "9debfda", "Cargo.toml", "Cargo.lock", "crates"], cwd=ROOT)
    baseline = args.out / "baseline"
    baseline.mkdir(parents=True)
    bundle = args.out / "source.tar"
    bundle.write_bytes(archive)
    with tarfile.open(bundle) as source:
        source.extractall(baseline, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {"glm_delivery": {}, "flash_repair": {}}
    for label, tree in (("before", baseline), ("after", ROOT)):
        binary = prior.first_edit.builder.build(tree, args.out / f"{label}-package", args.target, fixture)
        results["glm_delivery"][label] = glm_delivery(binary, args.out / f"glm-{label}")
        results["flash_repair"][label] = flash_repair(binary, args.out / f"flash-{label}")
    print(json.dumps(results, indent=2))
    before, after = (results["glm_delivery"][label] for label in ("before", "after"))
    assert before["outcome"] == "budget_exhausted", results
    assert before["fixture_request_bytes"] is None, results
    reservation = after["reservation"]
    assert reservation["input"]["method"] == "receipt_calibrated", after
    assert reservation["output_tokens"] > 2500, after
    assert reservation["input"]["tokens"] + reservation["output_tokens"] <= 6347, after
    facts = after["wire_facts"]
    assert facts["has_project_instructions"] and facts["has_two_run_fixture_contract"], after
    assert facts["has_scoped_result_assertion"], after
    assert facts["tools"] == [{"name": "create_file", "paths": ["crates/jiguang-cli/tests/search_preview.rs"]}], after
    flash = results["flash_repair"]["after"]
    facts = flash["wire_facts"]
    assert facts["has_separate_helper_guidance"] and facts["has_changed_arity_caller"], flash
    assert facts["has_shared_arity_repair"] and facts["has_project_instructions"], flash
    assert flash["reservation"]["input"]["tokens"] + flash["reservation"]["output_tokens"] <= 5743, flash


if __name__ == "__main__":
    main()
