#!/usr/bin/env python3
"""Capture the next request from earned review findings and failed regressions."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
from shutil import copytree
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PRIOR = TASKS / "JG-0195-regression-fixture-delivery/evidence"
spec = spec_from_file_location("fixture_delivery", PRIOR / "replay.py")
prior = module_from_spec(spec)
spec.loader.exec_module(prior)
probe = prior.probe


def seed(case, task, archives, original_state=None, extra_private=()):
    """Recreate the recorded tree and ledger without modifying the source case."""
    setup = probe.prior.review.replay.checkpoint
    setup.prior.bench.prepare(task, case)
    subprocess.run(["git", "apply", archives["patch"]], cwd=case / "workspace", check=True)
    original = str(archives["root"].resolve())
    ledger = [json.loads(line.replace(original, str(case)))
              for path in archives["tapes"] for line in path.read_text().splitlines()]
    assert ledger[-1]["kind"] == "run_settled"
    probe.install(case, ledger)
    target = next((case / "state").iterdir()) / ledger[0]["task_id"]
    if original_state is not None:
        state, = original_state.glob("state/*/" + ledger[0]["task_id"])
        for name in ("artifacts", "private-model-replay"):
            source = state / name
            if source.exists():
                copytree(source, target / name, dirs_exist_ok=True)
    for path in extra_private:
        copytree(path, target / "private-model-replay", dirs_exist_ok=True)
    return ledger


def run(binary, case, task, archives, original_state=None, extra_private=()):
    seed(case, task, archives, original_state, extra_private)
    wire = case / "request.json"
    env = {**os.environ, "JIGUANG_PROBE_WIRE": str(wire)}
    result = json.loads(subprocess.check_output([binary, case, "2"], env=env, text=True, timeout=150))
    if wire.exists():
        body = wire.read_text()
        result["observed"] = {
            "has_gpt_finding": "run ID absent from the entire ledger" in body,
            "has_events_method": "fn events(" in body,
            "has_paged_test": "fn status_pages_events_for_a_resumed_task_by_run()" in body,
            "has_fake_recipe": "workspace_setup_argv" in body,
            "has_flash_summary_diagnostic": "Matches: 1. Unreadable" in body,
        }
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("out", "target", "gpt-case", "gpt-tape", "flash-case", "sources"):
        parser.add_argument("--" + flag, type=lambda value: Path(value).resolve(),
                            required=flag != "sources", default=probe.prior.ROOT if flag == "sources" else None)
    parser.add_argument("--flash-private", type=lambda value: Path(value).resolve(),
                        required=True, action="append")
    args = parser.parse_args()
    args.out.mkdir()
    fixture = probe.fixture(args.out)
    source = fixture.read_text()
    anchor = "    run.budget.steps -= before.steps;"
    assert source.count(anchor) == 1
    # A new continuation can request two replies independently of the prior cap.
    fixture.write_text(source.replace(anchor, "    run.budget.steps = 2;"))
    binary = probe.prior.review.replay.build(args.sources, args.out / "harness", args.target,
                                             fixture)
    result = {}
    result["gpt-events"] = run(binary, args.out / "gpt-events", "events",
                               {"root": args.gpt_case, "tapes": [args.gpt_tape],
                                "patch": PRIOR / "observed-fixture/openai-events/candidate.diff"},
                               args.gpt_case)
    result["flash-search"] = run(binary, args.out / "flash-search", "search",
                                  {"root": args.flash_case,
                                   "tapes": [args.flash_case / "seed.jsonl", args.flash_case / "events.jsonl"],
                                   "patch": PRIOR / "exact-invocation/deepseek-search/candidate.diff"},
                                  args.flash_case, args.flash_private)
    (args.out / "replay.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
