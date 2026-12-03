#!/usr/bin/env python3
"""Compare native request assembly on two archived repair and termination events."""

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
ROOT = TASKS.parents[1]


def task_evidence(number):
    task, = TASKS.glob(f"JG-{number:04d}-*")
    return task / "evidence"


spec = spec_from_file_location("checkpoint", task_evidence(154) / "replay.py")
checkpoint = module_from_spec(spec)
spec.loader.exec_module(checkpoint)


def tape(model):
    cold = "deepseek" if model == "flash" else "glm"
    paths = [task_evidence(177) / f"cold-search/{cold}-search/events.jsonl"]
    if model == "flash":
        paths.append(task_evidence(178) / "flash-search/events.jsonl")
    paths.append(task_evidence(183) / f"{model}/events.jsonl")
    paths.extend(task_evidence(task) / f"{model}-events.jsonl" for task in range(184, 188))
    return "".join(path.read_text() for path in paths)


def seed(case, model):
    checkpoint.prior.bench.prepare("search", case)
    patch_task = 187 if model == "flash" else 185
    subprocess.run(["git", "apply", task_evidence(patch_task) / f"{model}-candidate.diff"],
                   cwd=case / "workspace", check=True)
    events = tape(model)
    for old in ("/private/tmp/jg177/cold-search/deepseek-search",
                "/private/tmp/jg177/cold-search/glm-search", "/private/tmp/jg183/flash-checkpoint"):
        events = events.replace(old, str(case))
    events = events.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    events = events.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    rows = [json.loads(line) for line in events.splitlines()]
    assert [row["seq"] for row in rows] == list(range(1, len(rows) + 1))
    if model == "glm":
        cutoff = 371
        run = rows[371]["run"]
        receipts = [rows[376]["usage"], rows[383]["usage"]]
    else:
        cutoff = 437
        # Keep the already truncated 800-token output cap. Give the retry enough
        # task allowance for the minimum output at the original byte estimate.
        run = rows[437]["run"]
        run["budget"]["tokens"] = 13_200
        run["budget"]["output_tokens"] = 800
        receipts = [rows[439]["usage"]]
    assert rows[cutoff - 1]["kind"] == "run_settled"
    (case / "run.json").write_text(json.dumps(run))
    (case / "receipts.json").write_text(json.dumps(receipts))
    seed_file = case / "seed.jsonl"
    seed_file.write_text("".join(json.dumps(row) + "\n" for row in rows[:cutoff]))
    checkpoint.install_cli_checkpoint(case, seed_file)


def measure(out, target):
    baseline = out / "baseline"
    baseline.mkdir(parents=True)
    with subprocess.Popen(["git", "archive", "07b4d98", "Cargo.toml", "Cargo.lock", "crates"],
                          cwd=ROOT, stdout=subprocess.PIPE) as archive:
        with tarfile.open(fileobj=archive.stdout, mode="r|") as bundle:
            bundle.extractall(baseline, filter="data")
        assert archive.wait() == 0
    result = {}
    for label, source in (("before", baseline), ("after", ROOT)):
        binary = checkpoint.prior.build(source, out / (label + "-package"), target,
                                        HERE / "replay.rs")
        result[label] = {}
        for model in ("glm", "flash"):
            case = out / f"{label}-{model}"
            seed(case, model)
            result[label][model] = json.loads(subprocess.check_output(
                [binary, case], text=True, timeout=60))
    return result


def validate(result):
    old, new = result["before"], result["after"]
    assert len(old["glm"]["requests"]) == 1 and old["glm"]["outcome"] == "budget_exhausted", old
    assert len(new["glm"]["requests"]) == 2 and new["glm"]["outcome"] == "needs_input", new
    retry = new["glm"]["requests"][1]
    assert retry["has_rejection_feedback"] and retry["has_scoped_version"], retry
    assert retry["has_review_finding"], retry
    assert retry["tools"] == new["glm"]["requests"][0]["tools"], retry
    assert new["glm"]["reservations"][1]["input"]["method"] == "receipt_calibrated", new
    early, = old["flash"]["requests"]
    later, = new["flash"]["requests"]
    assert 128 <= early["max_output_tokens"] < later["max_output_tokens"] == 800, result
    assert later["thinking"] == "disabled" and not later["tools"], later
    assert later["has_full_diff"] and later["has_verified_checks"], later
    assert new["flash"]["outcome"] == "completed", new


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "target"):
        parser.add_argument(f"--{option}", required=True, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    evidence = measure(args.out, args.target)
    print(json.dumps(evidence, indent=2), flush=True)
    validate(evidence)
