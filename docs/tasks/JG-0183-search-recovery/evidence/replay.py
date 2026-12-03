#!/usr/bin/env python3
"""Replay a search behavior repair before the unused helper was inserted."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
EARLIER = TASKS / "JG-0178-repair-verified-search/evidence"
spec = spec_from_file_location("earlier", EARLIER / "replay.py")
earlier = module_from_spec(spec)
spec.loader.exec_module(earlier)
ROOT = earlier.ROOT
BUILDER = earlier.builder


def seed(case):
    BUILDER.checkpoint.prior.bench.prepare("search", case)
    subprocess.run(["git", "apply", EARLIER / "flash-search/candidate.diff"],
                   cwd=case / "workspace", check=True)
    cold = earlier.PREVIOUS / "cold-search/deepseek-search/events.jsonl"
    continuation = EARLIER / "flash-search/events.jsonl"
    tape = cold.read_text() + continuation.read_text()
    tape = tape.replace("/private/tmp/jg177/cold-search/deepseek-search", str(case))
    tape = tape.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    tape = tape.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    rows = list(map(json.loads, tape.splitlines()))
    assert [row["seq"] for row in rows] == list(range(1, 81))
    assert rows[-1]["report"]["missing_criteria"] == ["behavior", "format", "quality", "regression"]
    latest_run = next(row["run"] for row in reversed(rows) if row["kind"] == "run_started")
    latest_run["budget"]["steps"] = rows[-1]["report"]["steps"] + 1
    path = case / "seed.jsonl"
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    BUILDER.checkpoint.install_cli_checkpoint(case, path)


def observations(case):
    namespace = sha256(str((case / "workspace").resolve()).encode()).hexdigest()
    with sqlite3.connect(case / "state" / namespace / "tasks.sqlite3") as database:
        rows = [json.loads(raw) for raw, in database.execute(
            "SELECT envelope FROM events WHERE seq > 80 ORDER BY seq"
        )]
    reads = [row["intent"]["call"] for row in rows if row["kind"] == "tool_started"
             and row["intent"]["call"]["tool"] == "read_file"]
    return reads


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--checkpoint", type=lambda value: Path(value).resolve())
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    if args.checkpoint is not None:
        seed(args.checkpoint)
        return
    if args.out is None or args.target is None:
        parser.error("--out and --target are required for the offline comparison")
    baseline = args.out / "baseline"
    baseline.mkdir(parents=True)
    archive = args.out / "source.tar"
    with archive.open("wb") as file:
        subprocess.run(["git", "archive", "2d07040", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=file, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(baseline, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, source in (("before", baseline), ("after", ROOT)):
        binary = BUILDER.build(source, args.out / f"{label}-package", args.target, fixture)
        case = args.out / label
        seed(case)
        result = subprocess.check_output([binary, case, "1", "8700", "24"],
                                         text=True, timeout=120)
        results[label] = {"request": json.loads(result), "reads": observations(case)}
    print(json.dumps(results, indent=2), flush=True)
    before, after = results["before"], results["after"]
    assert all(read["end_line"] < 650 for read in before["reads"]), before
    assert any(read["start_line"] <= 654 and read["end_line"] >= 700 for read in after["reads"]), after
    assert after["request"]["reservation"] is not None, after


if __name__ == "__main__":
    main()
