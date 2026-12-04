#!/usr/bin/env python3
"""Measure the next repair request using the two recorded, unchanged worktrees."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PRIOR = TASKS / "JG-0193-action-and-regression-quality/evidence"
spec = spec_from_file_location("checkpoint_replay", PRIOR / "replay.py")
prior = module_from_spec(spec)
spec.loader.exec_module(prior)


def fixture(output):
    path = prior.build_fixture(output)
    source = path.read_text()
    anchor = '        let turn = match env::var_os("JIGUANG_REPLAY_EDIT") {'
    assert source.count(anchor) == 1
    path.write_text(source.replace(anchor, """        if let Some(path) = env::var_os("JIGUANG_PROBE_WIRE") {
            std::fs::write(path, &bytes).unwrap();
        }
""" + anchor))
    return path


def checkpoint(case, provider, task):
    recorded = PRIOR / "continuations" / f"{provider}-{task}"
    baseline = recorded if provider == "deepseek" else prior.BASE / "candidate/openai-events"
    prepare = prior.review.replay.checkpoint
    prepare.prior.bench.prepare(task, case)
    subprocess.run(["git", "apply", baseline / "candidate.diff"], cwd=case / "workspace", check=True)
    original = (recorded / "recorded-root.txt").read_text().strip()
    rows = [json.loads(line) for line in
            (recorded / "events.jsonl").read_text().replace(original, str(case)).splitlines()]
    return rows


def install(case, rows):
    tape = case / "seed.jsonl"
    tape.write_text("".join(json.dumps(row) + "\n" for row in rows))
    prior.review.replay.checkpoint.install_cli_checkpoint(case, tape)


def replay(binary, case, provider, task, gpt_budget=None):
    rows = checkpoint(case, provider, task)
    env = os.environ.copy()
    if provider == "openai":
        run = next(row["run"] for row in rows if row["seq"] == 93)
        if gpt_budget is not None:
            run["budget"]["tokens"] = gpt_budget
        run_path = case / "run.json"
        run_path.write_text(json.dumps(run))
        env["JIGUANG_PROBE_RUN"] = str(run_path)
        rows = rows[:92]
    else:
        # Isolate request selection from provider-private continuation data.
        for row in rows:
            row.pop("assistant_replay", None)
            for entry in row.get("calls", []):
                entry.pop("replay", None)
            row.get("intent", {}).pop("replay", None)
    install(case, rows)
    env["JIGUANG_PROBE_WIRE"] = str(case / "request.json")
    result = json.loads(subprocess.check_output([binary, case, "1"], env=env, text=True, timeout=120))
    wire = case / "request.json"
    if wire.exists():
        text = wire.read_text()
        if provider == "openai":
            message = run["repair_regression"]["reason"]
            result["finding_copies"] = text.count(message)
            result["has_full_fixture_recipe"] = "workspace_setup_argv" in text
            result["has_same_task_paging_guidance"] = "Collect two distinct run_id" in text
        else:
            payload, = (data for message in json.loads(text)["messages"]
                        for item in message["content"] if item.get("type") == "text"
                        if (data := json.loads(item["text"])).get("untrusted_diagnostic"))
            result["diagnostic"] = payload["untrusted_diagnostic"]
            result["version_id"] = payload["version_id"]
            result["visible_source_lines"] = [int(line.split(" | ", 1)[0])
                                              for line in payload["untrusted_source"].splitlines()]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--target", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--sources", type=lambda value: Path(value).resolve(), default=prior.ROOT)
    parser.add_argument("--measure-gpt-with", type=int,
                        help="Also capture the complete GPT request with this synthetic allowance.")
    args = parser.parse_args()
    args.out.mkdir()
    binary = prior.review.replay.build(args.sources, args.out / "harness", args.target, fixture(args.out))
    results = {f"{provider}-{task}": replay(binary, args.out / f"{provider}-{task}", provider, task)
               for provider, task in (("deepseek", "search"), ("openai", "events"))}
    if args.measure_gpt_with is not None:
        results["openai-events-extra-allowance"] = replay(
            binary, args.out / "openai-events-extra-allowance", "openai", "events", args.measure_gpt_with)
    (args.out / "replay.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
