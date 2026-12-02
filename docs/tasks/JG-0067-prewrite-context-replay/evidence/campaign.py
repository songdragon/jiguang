#!/usr/bin/env python3
"""Run the three pre-write conditions on the same public-crate evaluator."""

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from contextvars import ContextVar
from functools import partial
import json
from pathlib import Path
import random
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0066-context-budget-and-discovery" / "evidence"))
from compare import summarize, unseen

RELEASES = {"semver": "1.0.28", "percent-encoding": "2.3.2"}
EXPERIMENT = "JIGUANG_JG0067_EXPERIMENT"
trial = ContextVar("trial")


def model_env(provider, original):
    env = original(provider)
    env.pop(EXPERIMENT, None)
    if trial.get() != "none":
        env[EXPERIMENT] = trial.get()
    return env


def case_run(spec, args, budget):
    round_id, project, provider, mode = spec
    trial.set(mode)
    case = args.out / f"r{round_id}-{mode}-{provider}-{project}-{args.input_bytes}"
    archive = args.archives / f"{project}-{RELEASES[project]}.crate"
    prepared = unseen.prepare_case(
        project, case, archive, args.upstream_rustc if project == "percent-encoding" else None,
    )
    unseen.run(prepared, case, args.runner, provider, budget=budget)
    return {"case": case.name, "experiment": mode, "round": round_id, **summarize(case)}


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ("runner", "out", "archives", "upstream-rustc"):
        cli.add_argument("--" + name, type=lambda value: Path(value).resolve(), required=True)
    cli.add_argument("--input-bytes", type=int, required=True, choices=(16000, 96000))
    cli.add_argument("--repeats", type=int, default=3)
    cli.add_argument("--parallelism", type=int, default=4)
    cli.add_argument("--start-round", type=int, default=1)
    args = cli.parse_args()
    args.out.mkdir()
    unseen.live.model_env = partial(model_env, original=unseen.live.model_env)
    budget = unseen.BUDGET.copy()
    budget[budget.index("--max-input-bytes") + 1] = str(args.input_bytes)
    randomizer = random.Random(args.input_bytes)
    items = []
    for round_id in range(args.start_round, args.start_round + args.repeats):
        wave = [
            (round_id, project, provider, mode)
            for project in RELEASES
            for provider in ("openai", "deepseek")
            for mode in ("none", "source", "repeated")
        ]
        randomizer.shuffle(wave)
        items.extend(wave)
    records = []
    with ThreadPoolExecutor(max_workers=args.parallelism) as pool:
        futures = {pool.submit(case_run, spec, args, budget): spec for spec in items}
        for future in as_completed(futures):
            try:
                receipt = future.result()
            except Exception as error:
                print("CASE ERROR", futures[future], type(error).__name__, error, flush=True)
                continue
            records.append(receipt)
            ordered = sorted(records, key=lambda record: record["case"])
            (args.out / "summary.json").write_text(json.dumps(ordered, indent=2) + "\n")
            print("RECEIPT", receipt["case"], receipt["outcome"], receipt["pass"],
                  receipt["known_tokens"], flush=True)
    if len(records) != len(items):
        sys.exit("Some live cases failed to produce a receipt.")


if __name__ == "__main__":
    main()
