#!/usr/bin/env python3
"""Compare GLM first-edit and Flash regression requests on their recorded workspaces."""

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
SOURCE = TASKS / "JG-0172-preserve-first-edit-evidence/evidence/replay.py"
spec = spec_from_file_location("first_edit", SOURCE)
first_edit = module_from_spec(spec)
spec.loader.exec_module(first_edit)

HERE = Path(__file__).resolve().parent


def seed_flash_regression(out, replay_request=False):
    first_edit.builder.checkpoint.prior.bench.prepare("events", out)
    archive = (HERE / "flash-before-regression.jsonl").read_text()
    archive = archive.replace("/private/tmp/jg171/live-flash", str(out))
    archive = archive.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang",
                              str(first_edit.ROOT))
    archive = archive.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    rows = list(map(json.loads, archive.splitlines()))
    last = rows[-1]
    assert last["report"]["missing_criteria"] == ["regression"], last
    patch = HERE / "flash-before-regression.diff"
    assert sha256(patch.read_bytes()).hexdigest() == last["report"]["workspace_diff"]["id"]
    repo = out / "workspace"
    subprocess.run(["git", "apply", patch], cwd=repo, check=True)
    if replay_request:
        run = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
        run["budget"]["steps"] = last["report"]["steps"] + 1
        run["user_input"] = (HERE / "flash-regression-input.txt").read_text().strip()
    seed = out / "seed.jsonl"
    seed.write_text("".join(json.dumps(row) + "\n" for row in rows))
    first_edit.builder.checkpoint.install_cli_checkpoint(out, seed)
    return repo


def flash_regression(binary, out):
    repo = seed_flash_regression(out, replay_request=True)
    command = ["git", "diff", "--binary"]
    before = subprocess.check_output(command, cwd=repo)
    result = subprocess.check_output([binary, out, "1", "11500", "24"], text=True, timeout=140)
    assert before == subprocess.check_output(command, cwd=repo)
    return json.loads(result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    prior = args.out / "source"
    prior.mkdir()
    archive = args.out / "source.tar"
    with archive.open("wb") as file:
        subprocess.run(["git", "archive", "ec59263", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=first_edit.ROOT, stdout=file, check=True)
    with tarfile.open(archive) as source:
        source.extractall(prior, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {"glm_search": {}, "flash_regression": {}}
    for label, root in (("before", prior), ("after", first_edit.ROOT)):
        binary = first_edit.builder.build(root, args.out / f"{label}-package", args.target, fixture)
        results["glm_search"][label] = first_edit.observe(binary, args.out / f"glm-{label}", "glm-search")
        results["flash_regression"][label] = flash_regression(binary, args.out / f"flash-{label}")
    print(json.dumps(results, indent=2), flush=True)
    before, after = (results["glm_search"][label] for label in ("before", "after"))
    old, new = (entry["wire_facts"] for entry in (before, after))
    path = "crates/jiguang-platform/src/tools.rs"
    assert old["implementation_path"] is None, before
    assert new["implementation_path"] == path, after
    assert {"name": "edit_file", "paths": [path]} in new["tools"], after
    target, = new["source"]
    assert target["shows_caller"] and target["shows_definition"], after
    assert new["has_project_instructions"] and new["has_current_failure"], after
    assert after["fixture_request_bytes"] < before["fixture_request_bytes"], results
    flash_before, flash_after = (results["flash_regression"][label] for label in ("before", "after"))
    assert not flash_before["wire_facts"]["has_two_run_fixture_contract"], flash_before
    assert flash_after["wire_facts"]["has_two_run_fixture_contract"], flash_after


if __name__ == "__main__":
    main()
