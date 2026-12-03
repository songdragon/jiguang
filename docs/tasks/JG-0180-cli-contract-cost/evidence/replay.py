#!/usr/bin/env python3
"""Replay the GLM paging requests locally, without using provider quota."""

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
PRIOR = TASKS / "JG-0179-complete-cold-matrix/evidence"
spec = spec_from_file_location("prior", PRIOR / "replay.py")
prior = module_from_spec(spec)
spec.loader.exec_module(prior)
ROOT = prior.prior.ROOT
BUILDER = prior.prior.builder
DEPENDENCY = "crates/jiguang-platform/src/storage/sqlite.rs"


def seed_glm(case, after_tool=None, through=None):
    BUILDER.checkpoint.prior.bench.prepare("events", case)
    text = (PRIOR / "cold-events/glm-events/events.jsonl").read_text()
    if through is not None:
        followups = ["first-probe.jsonl", "second-probe.jsonl"]
        if through == "dependency_edit":
            followups.append("dependency-edit.jsonl")
            subprocess.run(["git", "apply", HERE / "glm/candidate.diff"],
                           cwd=case / "workspace", check=True)
        text += "".join((HERE / "glm" / name).read_text() for name in followups)
    tape = list(map(json.loads, prior.relocate(text, case, "glm-events").splitlines()))
    if after_tool is not None:
        prefix = [row for row in tape if row["seq"] <= after_tool]
        terminal = tape[-1]
        assert prefix[-1]["kind"] == "tool_finished" and terminal["kind"] == "run_settled"
        terminal["seq"] = after_tool + 1
        terminal["at_ms"] = prefix[-1]["at_ms"]
        report = terminal["report"]
        report["known_tokens"] = sum(
            sum(row["usage"].values()) for row in prefix if row["kind"] == "model_finished"
        )
        report["steps"] = sum(row["kind"] == "model_started" for row in prefix)
        report["tools"] = sum(row["kind"] == "tool_started" for row in prefix)
        report["message"] = "Offline snapshot at the first completed tool batch."
        tape = [*prefix, terminal]
    if through is not None:
        # Reserve one fresh request in the harness, as an explicit resume would.
        last_run = next(row for row in reversed(tape) if row["kind"] == "run_started")
        last_run["run"]["budget"]["steps"] = tape[-1]["report"]["steps"] + 1
    path = case / "seed.jsonl"
    path.write_text("".join(json.dumps(row) + "\n" for row in tape))
    BUILDER.checkpoint.install_cli_checkpoint(case, path)


def seed_flash(case):
    BUILDER.checkpoint.prior.bench.prepare("events", case)
    patch = PRIOR / "flash-followup/candidate.diff"
    subprocess.run(["git", "apply", patch], cwd=case / "workspace", check=True)
    text = "".join(path.read_text() for path in (
        PRIOR / "cold-events/deepseek-events/events.jsonl",
        PRIOR / "flash-followup/events.jsonl",
        HERE / "flash/original-remaining.jsonl",
    ))
    path = case / "seed.jsonl"
    path.write_text(prior.relocate(text, case, "deepseek-events"))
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
        subprocess.run(["git", "archive", "26727b3", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=file, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(baseline, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, tree in (("before", baseline), ("after", ROOT)):
        binary = BUILDER.build(tree, args.out / f"{label}-package", args.target, fixture)
        results[label] = {}
        scenarios = [
            ("first_batch", 9, 23382),
            ("terminal", None, 1297),
            ("terminal_with_allowance", None, 7200),
            ("after_probes", None, 7200),
            ("flash_paired_lint", None, 4454),
        ]
        if label == "after":
            scenarios.append(("dependency_edit", None, 6200))
        for scenario, seq, allowance in scenarios:
            case = args.out / f"{label}-{scenario}"
            if scenario == "flash_paired_lint":
                seed_flash(case)
            else:
                through = scenario if scenario in {"after_probes", "dependency_edit"} else None
                seed_glm(case, seq, through)
            workspace = case / "workspace"
            before = subprocess.check_output(["git", "diff", "--binary"], cwd=workspace)
            response = subprocess.check_output([binary, case, "1", str(allowance), "24"],
                                               text=True, timeout=120)
            results[label][scenario] = json.loads(response)
            assert before == subprocess.check_output(["git", "diff", "--binary"], cwd=workspace)

    print(json.dumps(results, indent=2), flush=True)
    before, after = (results[label]["first_batch"]["wire_facts"] for label in ("before", "after"))
    assert not before["cli_ready"], before
    assert after["cli_ready"] and after["has_read_only_dependency_caller"], after
    assert after["allows_unwired_public_method"] and after["has_project_instructions"], after
    assert after["tools"] == [
        {"name": "request_input", "paths": None},
        {"name": "edit_file", "paths": [DEPENDENCY]},
    ], after
    source, = after["source"]
    assert source["path"] == DEPENDENCY and source["version_id"] > 0
    assert source["shows_storage_boundary"] and source["shows_storage_declaration"]
    for scenario in ("terminal_with_allowance", "after_probes"):
        candidate = results["after"][scenario]
        assert candidate["wire_facts"]["cli_ready"], candidate
        assert candidate["wire_facts"]["tools"] == after["tools"], candidate
    assert all(results[label]["terminal"]["reservation"] is None for label in results)
    before, after = (results[label]["flash_paired_lint"] for label in ("before", "after"))
    assert before["reservation"] is None, before
    assert after["reservation"]["output_tokens"] >= 1024, after
    assert after["wire_facts"]["tools"] == [{"name": "edit_file", "paths": [
        "crates/jiguang-cli/src/inspection.rs",
        "crates/jiguang-cli/src/commands.rs",
    ]}], after
    assert after["reservation"]["input"]["tokens"] + after["reservation"]["output_tokens"] <= 4454
    wiring = results["after"]["dependency_edit"]
    assert wiring["wire_facts"]["tools"] == [{"name": "edit_file", "paths": [
        "crates/jiguang-cli/src/commands.rs",
        "crates/jiguang-cli/src/inspection.rs",
        "crates/jiguang-cli/src/main.rs",
    ]}], wiring
    assert wiring["fixture_request_bytes"] < results["after"]["after_probes"]["fixture_request_bytes"]



if __name__ == "__main__":
    main()
