#!/usr/bin/env python3
"""Replay the failed Flash edit and execute one scripted numbered-range retry."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PRIOR = TASKS / "JG-0185-regression-repair-coverage/evidence"
spec = spec_from_file_location("earlier", PRIOR / "replay.py")
earlier = module_from_spec(spec)
spec.loader.exec_module(earlier)
BUILDER, ROOT, TEST = earlier.BUILDER, earlier.ROOT, earlier.TEST


def seed(case):
    archive = earlier.earlier
    BUILDER.checkpoint.prior.bench.prepare("search", case)
    subprocess.run(["git", "apply", PRIOR / "flash-candidate.diff"],
                   cwd=case / "workspace", check=True)
    tapes = [archive.COLD / "deepseek-search/events.jsonl",
             archive.FIRST_REPAIR / "flash-search/events.jsonl",
             archive.LAST_REPAIR / "flash/events.jsonl",
             earlier.PRIOR / "flash-events.jsonl", PRIOR / "flash-events.jsonl"]
    original = "".join(path.read_text() for path in tapes)
    for path in ("/private/tmp/jg177/cold-search/deepseek-search", "/private/tmp/jg183/flash-checkpoint"):
        original = original.replace(path, str(case))
    original = original.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    original = original.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    rows = list(map(json.loads, original.splitlines()))
    assert [row["seq"] for row in rows] == list(range(1, 370))
    assert rows[-2]["result"]["output"].startswith("Original text must occur exactly once")
    run = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
    run["budget"]["steps"] = rows[-1]["report"]["steps"] + 1
    tape = case / "seed.jsonl"
    tape.write_text("".join(json.dumps(row) + "\n" for row in rows))
    BUILDER.checkpoint.install_cli_checkpoint(case, tape)


def capture(binary, case, proposal=None):
    env = dict(os.environ)
    env.pop("JIGUANG_REPLAY_EDIT", None)
    if proposal is not None:
        stub = case / "proposal.json"
        stub.write_text(json.dumps(proposal))
        env["JIGUANG_REPLAY_EDIT"] = str(stub)
    result = subprocess.check_output([binary, case, "1", "15500", "28"], env=env, text=True, timeout=130)
    return json.loads(result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", required=True, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    baseline = args.out / "baseline"
    baseline.mkdir(parents=True)
    archive = args.out / "source.tar"
    with archive.open("wb") as stream:
        subprocess.run(["git", "archive", "2404246", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=stream, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(baseline, filter="data")
    program = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, tree in (("before", baseline), ("after", ROOT)):
        binary = BUILDER.build(tree, args.out / f"{label}-package", args.target, program)
        case = args.out / label
        seed(case)
        results[label] = capture(binary, case)
    before, after = results["before"], results["after"]
    assert before["wire_facts"]["numbered_edit_scope"] is None, before
    schema = after["wire_facts"]["numbered_edit_scope"]["properties"]
    assert after["wire_facts"]["thinking"] == "disabled", after
    bounds = schema["edits"]["items"]["properties"]["start_line"]
    assert bounds["minimum"] <= 353 <= 356 <= bounds["maximum"], bounds
    version, = schema["version_id"]["enum"]
    case = args.out / "scripted"
    seed(case)
    path = case / "workspace" / TEST
    lines = path.read_text().splitlines(keepends=True)
    stale_assertion = "".join(lines[352:356])
    assert stale_assertion.count('body.starts_with("needle")') == 1
    assert path.read_text().count(stale_assertion) == 2
    result = capture(binary, case, {"tool": "edit_line_ranges", "version_id": version,
                                    "edits": [{"start_line": 353, "end_line": 356, "new": ""}]})
    assert path.read_text() == "".join(lines[:352] + lines[356:]), result
    results["scripted"] = {"request": result, "only_selected_occurrence_changed": True}
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
