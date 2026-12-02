#!/usr/bin/env python3
"""Compare an official continuation with and without real preflight checks."""

import argparse
import json
import os
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] /
                       "JG-0040-long-self-development-evaluation" / "evidence"))
import benchmark as bench

CODING_TOKENS = 200_000
CLOSEOUT_TOKENS = 75_000
CODING_STEPS = 36
CLOSEOUT_STEPS = 12
CODING_TOOLS = 55
CLOSEOUT_TOOLS = 15
RUNS = 3
STATUS_SOURCE = (
    ("crates/jiguang-cli/src/main.rs", 55, 86),
    ("crates/jiguang-cli/src/commands.rs", 185, 212),
    ("crates/jiguang-cli/src/inspection.rs", 1, 90),
    ("crates/jiguang-cli/src/render.rs", 125, 205),
)
CLOSEOUT_INPUT = (
    "Continue the original task from the current patch and registered check results. "
    "Use the current failure evidence to make any still necessary targeted fix. "
    "Run every outstanding registered check on the final workspace and report the result."
)


def with_options(argv, **overrides):
    result = list(argv)
    for name, value in overrides.items():
        flag = f"--{name.replace('_', '-')}"
        result[result.index(flag) + 1] = str(value)
    return result


def coding_budget():
    return with_options(bench.BUDGET, max_tokens=CODING_TOKENS, max_steps=CODING_STEPS,
                        max_tools=CODING_TOOLS, max_runs=RUNS)


def read_events(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


def first_confirmed_write(events):
    writes = set()
    for row in events:
        if row["kind"] == "tool_started":
            intent = row["intent"]
            effect = intent["effect"]
            if isinstance(effect, dict) and any(
                change["before"] != change["after"] for change in effect.get("files", [])
            ):
                writes.add(intent["execution_id"])
        elif (row["kind"] == "tool_finished" and row["execution_id"] in writes
              and row["result"]["status"] == "ok"):
            return row["seq"]
    return None


def closeout_gate(final, events):
    if final["outcome"] != "budget_exhausted":
        return "coding_finished_with_other_outcome"
    if any(final[key] is not None for key in ("pending_operation", "pending_batch", "pending_approval")):
        return "pending_tool_state"
    if first_confirmed_write(events) is None:
        return "no_confirmed_write"
    initial = next(row["run"]["baseline"] for row in events
                   if row["kind"] == "run_started" and row["run"]["model"]["provider"] != "fake")
    current = final["report"]["workspace_snapshot"]
    if current is None or current == initial:
        return "no_current_changed_snapshot"
    return None


def probe_checks(out, runner, final, registered_ids):
    current_snapshot = final["report"]["workspace_snapshot"]
    stale = {entry["criterion_id"] for entry in final["current_missing_checks"]
             if entry["reason"] in ("not_run", "workspace_changed")}
    to_run = [name for name in registered_ids if name in stale]
    if not to_run:
        return final, {"executed": [], "stable": True, "seconds": 0}
    script = out / "closeout-checks.json"
    bench.write_json(script, [
        {"action": "tool", "call": {"tool": "verify", "criterion_id": name}} for name in to_run
    ] + [{"action": "needs_input", "message": "Automatic verification returned its actual results."}])
    env = bench.local_env()
    env["HOME"] = os.environ["HOME"]
    args = [runner, "--workspace", out / "workspace", "--data-dir", out / "state", "resume",
            final["task"]["id"], "--provider", "fake", "--profile", "baseline", "--fake-script",
            script, "--max-runs", "1", "--max-steps", "8", "--max-tools", str(len(to_run))]
    started = time.monotonic()
    code = bench.run_live(args, out / "closeout-checks.log", out / "workspace", env)
    checked = json.loads(bench.status(runner, out))
    events = [json.loads(line) for line in bench.status(runner, out, "--events").splitlines()]
    run_id = checked["run"]["id"]
    records = []
    for row in events:
        if row["kind"] != "tool_finished" or row["run_id"] != run_id:
            continue
        proof = row["result"].get("verification_evidence")
        if proof:
            records.append({"criterion_id": proof["criterion_id"], "exit_code": proof["exit_code"],
                            "verified_snapshot": proof["before"] == proof["after"] == current_snapshot})
    stable = (code == 1 and checked["outcome"] == "needs_input"
              and current_snapshot == checked["report"]["workspace_snapshot"]
              and checked["task"]["id"] == final["task"]["id"]
              and all(checked[key] is None for key in ("pending_operation", "pending_batch", "pending_approval"))
              and [r["criterion_id"] for r in records] == to_run
              and all(r["verified_snapshot"] and r["exit_code"] is not None for r in records))
    return checked, {"executed": records, "stable": stable, "seconds": round(time.monotonic() - started, 3)}


def complete_closeout(out, baseline, runner, provider, verify, coding, started=None):
    trace = coding
    final = json.loads((out / "final-status.json").read_text())
    events = read_events(out / "events.jsonl")
    gate = closeout_gate(final, events)
    automation = None
    final_request = False
    if gate is None:
        runner_record = json.loads((out / "runner.json").read_text())
        task_id = runner_record["task_id"]
        if verify:
            final, automation = probe_checks(out, runner, final, bench.CHECKS)
            if not automation["stable"]:
                gate = "verification_outside_expected_snapshot"
        if gate is None:
            probes = len(automation["executed"]) if automation else 0
            command = with_options(
                runner_record["options"], max_tokens=CLOSEOUT_TOKENS, max_steps=CLOSEOUT_STEPS,
                max_tools=CLOSEOUT_TOOLS - probes, max_runs=1,
            )
            command.extend(["--input", CLOSEOUT_INPUT])
            paid_env = bench.local_env()
            paid_env["HOME"] = os.environ["HOME"]
            key = bench.KEYS[provider]
            paid_env[key] = os.environ[key]
            final_request = True
            code = bench.run_live(command, out / "closeout.log", out / "workspace", paid_env)
            trace = bench.collect_trace(out, runner, code, task_id, None)
        else:
            trace = bench.collect_trace(out, runner, 1, task_id, None)
    coding_summary = {key: coding[key] for key in ("outcome", "model_requests", "known_tokens",
                      "provider_runs", "missing", "verified_criteria", "current_snapshot")}
    if "initial_source_ranges" in coding:
        trace["initial_source_ranges"] = coding["initial_source_ranges"]
    if started is not None:
        trace["seconds"] = round(time.monotonic() - started, 3)
    trace.update({
        "closeout_reserve": {
            "verify_first": verify, "stop_reason": gate, "continued_with_model": final_request,
            "coding": coding_summary, "automatic_checks": automation,
            "additional_tokens": trace["known_tokens"] - coding["known_tokens"],
            "additional_requests": trace["model_requests"] - coding["model_requests"],
            "configured_model_tokens": RUNS * CODING_TOKENS + CLOSEOUT_TOKENS,
            "configured_model_steps": RUNS * CODING_STEPS + CLOSEOUT_STEPS,
            "configured_total_tools": RUNS * CODING_TOOLS + CLOSEOUT_TOOLS,
        },
    })
    return bench.score_trial(out, baseline, trace, False)


def live(out, baseline, runner, provider, verify, finish_coding, prime_source, thinking):
    if finish_coding:
        if (out / "receipt.json").exists():
            raise ValueError("This trial has already been scored.")
        record = json.loads((out / "runner.json").read_text())
        cached = json.loads((out / "final-status.json").read_text())
        actual = json.loads(bench.status(runner, out))
        if record["provider"] != provider or record["binary_sha256"] != bench.sha(runner) or actual != cached:
            raise ValueError("The coding ledger differs from the saved boundary.")
        events = read_events(out / "events.jsonl")
        coding = bench.trace(events, cached, record["task_id"], 1, None)
        return complete_closeout(out, baseline, runner, provider, verify, coding)
    bench.prepare(out, baseline, argument_diagnostics=True)
    started = time.monotonic()
    seed_reads = STATUS_SOURCE if prime_source else ()
    coding = bench.live(out, baseline, runner, provider, False, argument_diagnostics=True,
                        budget=coding_budget(), seed_reads=seed_reads, thinking=thinking)
    coding["initial_source_ranges"] = seed_reads
    return complete_closeout(out, baseline, runner, provider, verify, coding, started)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--runner", type=Path, required=True)
    parser.add_argument("--provider", choices=bench.SETTINGS, required=True)
    parser.add_argument("--verify-before-closeout", action="store_true")
    parser.add_argument("--prime-status-source", action="store_true")
    parser.add_argument("--thinking", choices=("enabled", "disabled"))
    parser.add_argument("--finish-coding", action="store_true",
                        help="Finish a trial whose coding boundary was captured before the wrapper stopped.")
    args = parser.parse_args()
    if args.thinking is not None and args.provider != "deepseek":
        parser.error("--thinking applies to the DeepSeek comparison.")
    return live(args.out.resolve(), args.baseline.resolve(strict=True),
                args.runner.resolve(strict=True), args.provider, args.verify_before_closeout,
                args.finish_coding, args.prime_status_source, args.thinking)


if __name__ == "__main__":
    sys.exit(main())
