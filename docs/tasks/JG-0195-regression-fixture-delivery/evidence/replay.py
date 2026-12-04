#!/usr/bin/env python3
"""Project the same pre-regression worktrees through both model protocols."""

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
PREVIOUS = TASKS / "JG-0194-bounded-repair-context/evidence"
spec = spec_from_file_location("request_probe", PREVIOUS / "replay.py")
probe = module_from_spec(spec)
spec.loader.exec_module(probe)


def seed(case, vendor, task, endpoint, private_replay=None):
    if vendor == "deepseek" and task == "search":
        archive = probe.PRIOR / "continuations/deepseek-search"
        recorded_root = (archive / "recorded-root.txt").read_text().strip()
        filename = "search_preview.rs"
    else:
        archive = probe.prior.BASE / "candidate" / f"{vendor}-{task}"
        task_file = (archive / "task.txt").read_text().splitlines()[0]
        recorded_root = str(Path(task_file.split()[-1].removesuffix(".")).parent)
        filename = "event_pages.rs"
    bench = probe.prior.review.replay.checkpoint.prior.bench
    bench.prepare(task, case)
    subprocess.run(["git", "apply", f"--exclude=crates/jiguang-cli/tests/{filename}",
                    archive / "candidate.diff"], cwd=case / "workspace", check=True)
    rows = [json.loads(line) for line in
            (archive / "events.jsonl").read_text().replace(recorded_root, str(case)).splitlines()]
    head = rows[:endpoint]
    assert head[-1]["seq"] == endpoint
    started = next(row for row in reversed(head) if row["kind"] == "run_started")
    own_rows = head[started["seq"] - 1:]
    last_proof = next(row["result"]["verification_evidence"]["before"] for row in reversed(own_rows)
                      if row.get("result", {}).get("verification_evidence"))
    if private_replay is None:
        for row in head:
            row.pop("assistant_replay", None)
            for call in row.get("calls", []):
                call.pop("replay", None)
            row.get("intent", {}).pop("replay", None)
    report = rows[-1]["report"].copy()
    report.update(outcome="budget_exhausted", message="Offline preparation checkpoint.",
                  steps=sum(row["kind"] == "model_started" for row in own_rows),
                  tools=sum(row["kind"] == "tool_started" for row in own_rows),
                  known_tokens=sum(sum(row["usage"].values()) for row in own_rows
                                   if row.get("usage")),
                  estimated_tokens=0, workspace_snapshot=last_proof)
    probe.install(case, head + [{**rows[-1], "seq": endpoint + 1, "report": report}])
    if private_replay is not None:
        task_state = next((case / "state").iterdir()) / head[0]["task_id"]
        for store in private_replay:
            copytree(store, task_state / "private-model-replay", dirs_exist_ok=True)
    return head[0]["task"], started["run"], report


def run_case(binary, out, provider, task, endpoint):
    seed(out, provider, task, endpoint)
    wire = out / "request.json"
    env = {**os.environ, "JIGUANG_PROBE_WIRE": str(wire)}
    result = json.loads(subprocess.check_output([binary, out], env=env, text=True, timeout=120))
    if wire.exists():
        text = wire.read_text()
        result["fixture_facts"] = dict(
            separate_state="tempdir/state" in text or "sibling state" in text,
            status_jsonl="one JSON value per line" in text or "JSON Lines" in text,
            nested_run_exit_assertion=("Assert both launches succeed" in text
                                       or "Check the launch exit status before inspecting events" in text),
            second_run="Collect two distinct run_id" in text,
            run_filter_cross_task_guard="Starting a second Task cannot exercise" in text,
            cli_protocol_recipe="workspace_setup_argv" in text,
            tested_rust_fixture="untrusted_setup" in text and "Adapt the observed Rust fixture as a unit" in text,
            observed_resume_helper="Use the shown fixture's run helper twice" in text,
            optional_run_id="null run_id" in text,
            exact_search_call="search_invocation" in text and "status_events_args" in text,
        )
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--target", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--sources", type=lambda value: Path(value).resolve(),
                        default=probe.prior.ROOT)
    args = parser.parse_args()
    args.out.mkdir()
    binary = probe.prior.review.replay.build(args.sources, args.out / "harness", args.target,
                                             probe.fixture(args.out))
    results = {f"{provider}-{task}": run_case(binary, args.out / f"{provider}-{task}",
                                             provider, task, endpoint)
               for provider, task, endpoint in (("deepseek", "search", 51), ("openai", "events", 54),
                                                ("deepseek", "events", 80))}
    (args.out / "replay.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
