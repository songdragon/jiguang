#!/usr/bin/env python3
"""Compare GLM regression and Flash verdict requests on their recorded workspaces."""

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
FIRST = TASKS / "JG-0172-preserve-first-edit-evidence/evidence/replay.py"
PRIOR = TASKS / "JG-0174-portable-first-write/evidence/glm-search"
HERE = Path(__file__).resolve().parent
spec = spec_from_file_location("first_edit", FIRST)
first_edit = module_from_spec(spec)
spec.loader.exec_module(first_edit)


def seed_glm_regression(out, after_output_limit=False):
    first_edit.seed(out, "glm-search")
    repo = out / "workspace"
    subprocess.run(["git", "apply", PRIOR / "candidate.diff"], cwd=repo, check=True)
    seed = out / "seed.jsonl"
    tape = (PRIOR / "events.jsonl").read_text()
    if after_output_limit:
        tape += (HERE / "glm-search" / "events.jsonl").read_text()
    tape = tape.replace("/private/tmp/jg174/glm-search", str(out))
    tape = tape.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(first_edit.ROOT))
    tape = tape.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    rows = list(map(json.loads, tape.splitlines()))
    last = rows[-1]
    assert last["report"]["missing_criteria"] == ["regression"]
    run = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
    run["budget"]["steps"] = last["report"]["steps"] + 1
    run["budget"]["output_tokens"] = 3600 if after_output_limit else 2500
    with seed.open("a") as data:
        data.write("".join(json.dumps(row) + "\n" for row in rows))
    (out / "state").rename(out / "prefix-state")
    first_edit.builder.checkpoint.install_cli_checkpoint(out, seed)
    return repo


def glm_regression(binary, out):
    repo = seed_glm_regression(out)
    command = ["git", "diff", "--binary"]
    before = subprocess.check_output(command, cwd=repo)
    report = json.loads(subprocess.check_output([binary, out, "1", "10611", "20"], text=True, timeout=140))
    assert before == subprocess.check_output(command, cwd=repo)
    return report


def flash_review(binary, out, after_output_limit):
    first_edit.builder.checkpoint.prior.bench.prepare("events", out)
    repo = out / "workspace"
    recorded = HERE / "flash-paging"
    patch = recorded / "candidate.diff"
    grade = json.loads((recorded / "grade.json").read_text())
    assert sha256(patch.read_bytes()).hexdigest() == grade["patch_sha256"]
    subprocess.run(["git", "apply", patch], cwd=repo, check=True)
    prefix = PRIOR.parent / "flash-before-regression.jsonl"
    tape = prefix.read_text() + (recorded / "events.jsonl").read_text()
    tape = tape.replace("/private/tmp/jg171/live-flash", str(out))
    tape = tape.replace("/private/tmp/jg175/flash-paging", str(out))
    tape = tape.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(first_edit.ROOT))
    tape = tape.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    stop = 209 if after_output_limit else 196
    rows = [row for row in map(json.loads, tape.splitlines()) if row["seq"] <= stop]
    last = rows[-1]
    assert last["seq"] == stop and not last["report"]["missing_criteria"]
    run = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
    run["budget"]["steps"] = last["report"]["steps"] + 1
    run["budget"]["output_tokens"] = 2400
    seed = out / "seed.jsonl"
    seed.write_text("".join(json.dumps(row) + "\n" for row in rows))
    first_edit.builder.checkpoint.install_cli_checkpoint(out, seed)
    result = subprocess.check_output([binary, out, "1", "13900", "12"], text=True, timeout=140)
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
        subprocess.run(["git", "archive", "534bc91", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=first_edit.ROOT, stdout=file, check=True)
    with tarfile.open(archive) as source:
        source.extractall(prior, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {"glm_regression": {}, "flash_verdict_retry": {}}
    for label, root in (("before", prior), ("after", first_edit.ROOT)):
        binary = first_edit.builder.build(root, args.out / f"{label}-package", args.target, fixture)
        results["glm_regression"][label] = glm_regression(binary, args.out / f"glm-{label}")
        results["flash_verdict_retry"][label] = flash_review(binary, args.out / f"flash-{label}", True)
    results["flash_first_verdict"] = flash_review(binary, args.out / "flash-first", False)
    print(json.dumps(results, indent=2), flush=True)
    before, after = (results["glm_regression"][label] for label in ("before", "after"))
    assert before["outcome"] == "budget_exhausted" and before["fixture_request_bytes"] is None, before
    assert after["wire_facts"]["has_two_run_fixture_contract"], after
    assert after["wire_facts"]["has_project_instructions"], after
    assert {"name": "create_file", "paths": ["crates/jiguang-cli/tests/search_preview.rs"]} in after["wire_facts"]["tools"], after
    assert after["reservation"]["input"]["tokens"] + after["reservation"]["output_tokens"] <= 10611, after
    before, after = (results["flash_verdict_retry"][label]["wire_facts"] for label in ("before", "after"))
    assert before["thinking"] == "enabled" and after["thinking"] == "disabled", results
    assert after == {**before, "thinking": "disabled"}, results
    assert after["tools"] == [] and after["complete_diff_bytes"] > 12000, after
    assert after["verified_check_count"] == 5, after
    first = results["flash_first_verdict"]["wire_facts"]
    assert first["thinking"] == "enabled" and first["complete_diff_bytes"] == after["complete_diff_bytes"], first


if __name__ == "__main__":
    main()
