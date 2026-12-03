#!/usr/bin/env python3
"""Render scoped search requests from frozen runs without a provider call."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PREVIOUS = TASKS / "JG-0177-scoped-regression-and-search-matrix/evidence"
spec = spec_from_file_location("previous", PREVIOUS / "replay.py")
previous = module_from_spec(spec)
spec.loader.exec_module(previous)
builder = previous.prior.builder
ROOT = previous.prior.ROOT


def add_gpt_finding(case):
    tape = case / "seed.jsonl"
    prefix = list(map(json.loads, tape.read_text().splitlines()))
    text = (PREVIOUS / "gpt-closeout/events.jsonl").read_text()
    text = text.replace("/private/tmp/jg177/cold-search/openai-search", str(case))
    text = text.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    rows = list(map(json.loads, text.splitlines()))
    assert rows[0]["seq"] == prefix[-1]["seq"] + 1
    finding, = [row for row in rows if row["kind"] == "review_repair_requested"]
    assert finding["criterion_id"] == "regression"
    started = rows[0]["run"]
    started["budget"]["steps"] = rows[-1]["report"]["steps"] + 1
    with tape.open("a") as stream:
        stream.writelines(json.dumps(row) + "\n" for row in rows)
    (case / "state").rename(case / "cold-state")
    builder.checkpoint.install_cli_checkpoint(case, tape)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", required=True, type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    baseline = args.out / "baseline"
    baseline.mkdir(parents=True)
    archive = args.out / "source.tar"
    with archive.open("wb") as stream:
        subprocess.run(["git", "archive", "66a39e1", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=stream, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(baseline, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, tree in (("before", baseline), ("after", ROOT)):
        binary = builder.build(tree, args.out / f"{label}-package", args.target, fixture)
        for name in ("openai-search", "deepseek-search"):
            case = args.out / f"{name}-{label}"
            tokens, tools = previous.seed(case, name)
            if name == "openai-search":
                add_gpt_finding(case)
                tokens = 5800
            result = subprocess.check_output([binary, case, "1", str(tokens), str(tools)], text=True, timeout=140)
            results.setdefault(name, {})[label] = json.loads(result)
    print(json.dumps(results, indent=2))
    before, after = (results["openai-search"][key] for key in ("before", "after"))
    assert before["outcome"] == "budget_exhausted" and before["fixture_request_bytes"] is None, before
    facts = after["wire_facts"]
    assert facts["has_cli_tool_result_fields"], facts
    assert {"name": "edit_file", "paths": ["crates/jiguang-cli/tests/search_preview.rs"]} in facts["tools"], facts
    reservation = after["reservation"]
    assert reservation["input"]["method"] == "receipt_calibrated", after
    assert reservation["input"]["tokens"] + reservation["output_tokens"] <= 5800, after
    flash = results["deepseek-search"]["after"]["wire_facts"]
    assert flash["has_current_edit_version_guidance"], flash
    assert any(row["path"] == "crates/jiguang-platform/src/tools.rs"
               and row["shows_caller"] and row["shows_definition"]
               for row in flash["source"]), flash


if __name__ == "__main__":
    main()
