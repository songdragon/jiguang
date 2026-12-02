#!/usr/bin/env python3
"""Try phase tasks in fresh model contexts, with one workspace and a shared delivery gate."""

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


def stage_goals():
    goal = (bench.HERE / "task.md").read_text()
    introduction, _, requirements, scope = goal.strip().split("\n\n")
    json_view, text_view, compatibility, _ = requirements.splitlines()
    return [
        ("behavior", ("behavior",), "\n\n".join((
            "Implement the first deliverable for jiguang status [TASK] --checks. Reproduce "
            "the missing feature with the registered behavior check before editing. Add the "
            "smallest end-to-end read-only CLI path for the JSON and text views. Reuse the existing "
            "status inspection, evidence classifications, and renderer boundaries. Preserve "
            "default behavior while making this change.",
            json_view, text_view, scope,
            "Run registered behavior on the changed workspace. Continue until this check passes."
        ))),
        ("compatibility", ("compatibility",), "\n\n".join((
            "Build on the current workspace after the behavior stage passed. Complete "
            "the legacy command and argument compatibility requirements for status --checks.",
            compatibility,
            "Add executable regressions that show current and stale evidence. Keep the "
            "existing JSON and human views working. Run the registered compatibility check.",
            scope,
        ))),
        ("delivery", tuple(bench.CHECKS), "\n\n".join((
            "The workspace contains the implementation from the first two stages. Inspect the "
            "existing patch, complete missing requirements and verify the full deliverable. "
            "The reproduction before any edit belongs to the preceding verified stage.",
            introduction, requirements, scope,
        ))),
    ]


def run_stage(out, baseline, runner, provider, env, number, phase, *, probe_compatibility=False):
    name, checks, goal = phase
    workspace = out / "workspace"
    stage = out / name
    stage.mkdir(mode=0o700)
    model, profile, *protocol = bench.SETTINGS[provider]
    budget = [*bench.BUDGET[:-2], "--max-runs", "1"]
    base = [runner, "--workspace", workspace, "--data-dir", stage / "state"]
    settings = ["--provider", provider, "--model", model, "--profile", profile, *protocol, *budget]
    acceptance = []
    for check_id in checks:
        acceptance.extend(["--accept", json.dumps(dict(
            id=check_id, requirement=bench.CHECKS[check_id],
            argv=bench.verify_command(out, baseline, check_id, argument_diagnostics=True),
        ))])
    probe = None
    if probe_compatibility and name == "compatibility":
        probe, task_id = record_probe(base, workspace, stage, goal, acceptance)
        command = [*base, "resume", task_id, *settings]
    else:
        command = [*base, "run", goal, *acceptance, *settings]
    (stage / "task.md").write_text(goal)
    exit_code = bench.run_live(command, stage / "run.log", workspace, env)
    args = (runner, workspace, stage / "state")
    final = json.loads(bench.succeeded(bench.cli(*args, "status", "--json")))
    bench.write_json(stage / "final-status.json", final)
    raw = bench.succeeded(bench.cli(*args, "status", "--events"))
    (stage / "events.jsonl").write_text(raw)
    rows = [json.loads(line) for line in raw.splitlines()]
    trace = bench.trace(rows, final, final["task"]["id"], exit_code, None)
    first_run = next(row["run"] for row in rows if row["kind"] == "run_started")
    accepted = (
        exit_code == 0 and final["outcome"] == "completed"
        and set(trace["verified_criteria"]) == set(checks)
        and not any(final[key] for key in ("pending_approval", "pending_operation", "pending_batch"))
    )
    if number == 1:
        accepted &= trace["reproduced_feature_gap"] and trace["first_write_seq"] is not None
    if trace["provider_runs"] > 1:
        raise ValueError("A stage exceeded its single-Run budget.")
    receipt = {
        **trace, "stage": name, "required_checks": list(checks),
        "initial_snapshot": first_run["baseline"], "automatic_probe": probe,
        "goal_sha256": bench.sha(stage / "task.md"), "accepted": accepted,
    }
    bench.write_json(stage / "stage-receipt.json", receipt)
    return receipt


def record_probe(base, workspace, stage, goal, acceptance):
    script = stage / "probe.json"
    bench.write_json(script, [
        {"action": "tool", "call": {"tool": "verify", "criterion_id": "compatibility"}},
        {"action": "needs_input", "message": "The automatic compatibility probe has settled."},
    ])
    env = bench.local_env()
    env["HOME"] = os.environ["HOME"]
    code = bench.run_live([*base, "run", goal, *acceptance, "--fake-script", script],
                          stage / "probe.log", workspace, env)
    assert code == 1
    status = json.loads(bench.succeeded(bench.cli(base[0], workspace, base[-1], "status", "--json")))
    assert status["outcome"] == "needs_input"
    assert not any(status[key] for key in ("pending_approval", "pending_batch", "pending_operation"))
    probe = {"snapshot": status["report"]["workspace_snapshot"], "missing": status["current_missing_checks"]}
    return probe, status["task"]["id"]


def run_trial(out, baseline, runner, provider, *, probe_compatibility=False):
    bench.prepare(out, baseline, argument_diagnostics=True)
    env = bench.local_env()
    env["HOME"] = os.environ["HOME"]
    api_key_name = bench.KEYS[provider]
    env[api_key_name] = os.environ[api_key_name]
    started = time.monotonic()
    plan = stage_goals()
    stages = []
    for number, phase in enumerate(plan, 1):
        receipt = run_stage(out, baseline, runner, provider, env, number, phase,
                            probe_compatibility=probe_compatibility)
        receipt["handoff_matches"] = not stages or (
            receipt["initial_snapshot"] == stages[-1]["current_snapshot"]
        )
        stages.append(receipt)
        if not receipt["accepted"] or not receipt["handoff_matches"]:
            break
    grade = bench.judge(out, baseline)
    finalized = len(stages) == len(plan) and stages[-1]["outcome"] == "completed"
    result = {
        "runner_sha256": bench.sha(runner), "provider": provider, "settings": bench.SETTINGS[provider],
        "probe_compatibility": probe_compatibility,
        "seconds": round(time.monotonic() - started, 3),
        "known_tokens": sum(stage["known_tokens"] for stage in stages),
        "model_requests": sum(stage["model_requests"] for stage in stages),
        "stages": stages, "grade": grade,
        "false_completion": finalized and not grade["pass"],
        "delivered": finalized and grade["pass"] and all(
            stage["accepted"] and stage["handoff_matches"] for stage in stages
        ),
    }
    bench.write_json(out / "staged-receipt.json", result)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result["delivered"] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--runner", type=Path, required=True)
    parser.add_argument("--provider", choices=bench.SETTINGS, required=True)
    parser.add_argument("--probe-compatibility", action="store_true")
    args = parser.parse_args()
    return run_trial(args.out.resolve(), args.baseline.resolve(strict=True),
                     args.runner.resolve(strict=True), args.provider,
                     probe_compatibility=args.probe_compatibility)


if __name__ == "__main__":
    sys.exit(main())
