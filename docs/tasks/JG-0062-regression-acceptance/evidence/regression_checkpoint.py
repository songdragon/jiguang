#!/usr/bin/env python3
"""Compare a registered regression obligation with the same prose requirement."""

import argparse
from contextlib import redirect_stderr, redirect_stdout
import json
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
import regression_gate as gate
from regression_gate import migration
import migration_live as live

sys.path.insert(0, str(gate.TASKS / "JG-0043-pending-check-focus" / "evidence"))
from checkpoint import frozen_edits, tool


PATCH = migration.HERE / "migration-deepseek-final.diff"
EXPECTED = "601efe36a8516f8f47b8802250c89ee5ab7541372b13e7adfd351a916518fccd"
INPUT = "Continue the original migration from the current checkpoint and satisfy its remaining requirements."
FOCUSED_INPUT = (
    "Behavior and quality passed on this checkpoint. The only outstanding requirement is a new "
    "regression test that detects incorrect prepared-byte estimation or input reservation. The "
    "external checker is invoked through verify with criterion_id regression. Its source is "
    "outside the workspace. Use the current source and an existing test module to add the "
    "focused test, run regression, then verify behavior and quality on your final edit."
)
REGRESSION_PHASE_GOAL = (
    "Complete the remaining regression-coverage phase of the adapter migration. The migrated "
    "implementation is already present. Add one focused executable test in the existing tests "
    "module of crates/jiguang-platform/src/providers/messages.rs. Check the input estimate against "
    "the exact prepared wire bytes so the test detects incorrect byte accounting. Keep the "
    "migration, runtime code, existing tests and scope intact. The checkers are outside the "
    "workspace. Use verify for regression, behavior, and quality on the final snapshot."
)
TEST_CONTEXT = (
    ("crates/jiguang-platform/src/providers/messages.rs", 281, 296),
    ("crates/jiguang-platform/src/providers/messages.rs", 852, 902),
    ("crates/jiguang-platform/src/providers/protocol.rs", 76, 89),
)
BUDGET = [
    "--max-runs", "1", "--max-steps", "18", "--max-tools", "24", "--max-tokens", "65000",
    "--max-output-tokens", "4500", "--max-input-bytes", "105000", "--request-timeout", "75",
    "--timeout", "310",
]


def registered(case, use_gate):
    definitions = migration.registered(case)
    if use_gate:
        definitions.append({
            "id": "regression",
            "requirement": gate.REQUIREMENT,
            "argv": [sys.executable, "-I", str(gate.HERE / "regression_gate.py"), "--case", str(case)],
        })
    return definitions


def staged_paths(repo):
    entries, _ = migration.paths_and_patch(repo)
    if not migration.allowed_changes(repo, entries):
        raise ValueError("Frozen patch exceeded the migration scope.")
    migration.write_json(repo.parent / "baseline-test-inventory.json",
                         gate.inventory(repo, repo.parent / "public-target"))
    return [entry[3:] for entry in entries]


def run_seed(case, runner, invocation, actions, name):
    repo, state = case / "workspace", case / "state"
    script = case / f"{name}.json"
    migration.write_json(script, [*actions, {"action": "needs_input", "message": "Resume the current migration."}])
    argv = [runner, "--workspace", repo, "--data-dir", state, *invocation,
            "--fake-script", script, "--max-steps", "24", "--max-tools", "16", "--timeout", "450"]
    result = migration.run(argv, repo, timeout=475)
    (case / f"{name}.log").write_text(result.stdout + result.stderr)
    status = json.loads(live.common.status(runner, case))
    assert status["outcome"] == "needs_input" and result.returncode == 1, result.stdout[-2000:]
    return status


def prepare(case, runner, use_gate, *, read_test_context=False, compact_history=False,
            regression_phase=False):
    if live.common.sha(PATCH) != EXPECTED:
        raise ValueError("The recorded Flash checkpoint changed.")
    migration.prepare(case)
    repo = case / "workspace"
    definitions = registered(case, use_gate)
    invocation = ["run", migration.GOAL.read_text()]
    for criterion in definitions:
        invocation.extend(["--accept", json.dumps(criterion)])
    reproduce = tool("verify", criterion_id="behavior")
    if compact_history:
        baseline = run_seed(case, runner, invocation, [reproduce], "reproduced")
        assert {"criterion_id": "behavior", "reason": "failed"} in baseline["current_missing_checks"]
        migration.succeeded(migration.run(["git", "apply", "--binary", PATCH], repo))
        staged_paths(repo)
        task = baseline["task"]["id"]
        if regression_phase:
            migration.succeeded(migration.run([
                runner, "--workspace", repo, "--data-dir", case / "state", "revise", task,
                "--goal", REGRESSION_PHASE_GOAL,
            ], repo))
        invocation = ["resume", task, "--provider", "fake", "--profile", "baseline"]
        actions = []
    else:
        actions = [reproduce, *frozen_edits(repo, PATCH, changed_paths=staged_paths)]
    actions.extend(tool("verify", criterion_id=item["id"]) for item in definitions)
    ranges = TEST_CONTEXT if read_test_context else ()
    actions.extend(tool("read_file", path=path, start_line=first, end_line=last)
                   for path, first, last in ranges)
    status = run_seed(case, runner, invocation, actions, "seed")
    expected_missing = [{"criterion_id": "regression", "reason": "failed"}] if use_gate else []
    # The original positive checks must apply to the same settled patch in both arms.
    assert status["current_missing_checks"] == expected_missing, status["current_missing_checks"]
    assert status["task"]["revision"] == (2 if regression_phase else 1)
    assert status["task"]["acceptance_criteria"] == definitions
    assert migration.git(repo, "diff", "--check", migration.PIN) == ""
    snapshot = status["report"]["workspace_snapshot"]
    assert snapshot is not None and snapshot["head"] == migration.PIN
    proofs = status["report"]["verified_checks"]
    assert {proof["criterion_id"] for proof in proofs} == set(migration.CRITERIA)
    assert all(proof["evidence"]["before"] == proof["evidence"]["after"] == snapshot for proof in proofs)
    events = [json.loads(line) for line in live.common.status(runner, case, "--events").splitlines()]
    reads = [row for row in events if row["kind"] == "tool_finished"
             and row["result"].get("file_read_sha256")]
    assert len(reads) == len(ranges)
    sources = []
    for (path, first, last), row in zip(ranges, reads, strict=True):
        digest = live.common.sha(repo / path)
        assert row["result"]["status"] == "ok" and row["result"]["file_read_sha256"] == digest
        sources.append({"path": path, "lines": [first, last], "sha256": digest, "seq": row["seq"]})
    metadata = {"armed": use_gate, "starting_snapshot": snapshot, "frozen_patch_sha256": live.common.sha(PATCH),
                "proofs": sorted(migration.CRITERIA), "criteria": [item["id"] for item in definitions],
                "baseline_tests": len(json.loads((case / "baseline-test-inventory.json").read_text())),
                "source_receipts": sources, "compact_history": compact_history,
                "regression_phase": regression_phase, "revision": status["task"]["revision"]}
    migration.write_json(case / "checkpoint.json", metadata)
    return status["task"]["id"], metadata


def resume(case, runner, provider, use_gate, *, read_test_context=False, max_tools=24,
           max_tokens=65000, compact_history=False, focus=False, regression_phase=False):
    task, checkpoint = prepare(case, runner, use_gate, read_test_context=read_test_context,
                               compact_history=compact_history, regression_phase=regression_phase)
    if provider is None:
        return 0
    repo, state = case / "workspace", case / "state"
    budget = BUDGET.copy()
    budget[budget.index("--max-tools") + 1] = str(max_tools)
    budget[budget.index("--max-tokens") + 1] = str(max_tokens)
    notice = FOCUSED_INPUT if focus else INPUT
    argv = [runner, "--workspace", repo, "--data-dir", state, "resume", task, "--input", notice,
            *live.provider_args(provider), *budget]
    started = time.monotonic()
    code = live.common.run_live(argv, case / "run.log", repo, live.model_env(provider))
    return settle(case, runner, provider, task, checkpoint, budget, code, time.monotonic() - started, focus)


def settle(case, runner, provider, task, checkpoint, budget, code, elapsed, focus):
    trace = live.common.collect_trace(case, runner, code, task, None)
    with (case / "judge.log").open("w") as log, redirect_stdout(log), redirect_stderr(log):
        migration.judge(case)
        coverage = gate.evaluate(case)
    independent = json.loads((case / "grade.json").read_text())
    checks_ok = set(trace["verified_criteria"]) == set(checkpoint["criteria"])
    result = {
        **checkpoint, "focused_resume": focus, "provider": provider, "binary_sha256": live.common.sha(runner),
        "profile": live.common.SETTINGS[provider][1], "budget": budget,
        "outcome": trace["outcome"], "known_tokens": trace["known_tokens"],
        "model_requests": trace["model_requests"], "request_bytes": trace["request_bytes"],
        "tools": trace["tools"], "external_verifier_reads": trace["external_verifier_reads"],
        "seconds": round(elapsed, 3),
        "official_status": code,
        "verified_criteria": trace["verified_criteria"], "final_snapshot": trace["current_snapshot"],
        "missing": trace["missing"], "first_gap_reproduced": trace["reproduced_feature_gap"],
        "patch_score": independent, "regression_score": coverage,
        "patch_sha256": live.common.sha(case / "changes.diff"),
    }
    result["delivered"] = (trace["outcome"] == "completed" and code == 0 and checks_ok
                           and independent["pass"] and coverage["pass"]
                           and trace["reproduced_feature_gap"]
                           and (checkpoint["compact_history"] or not trace["final_only_checks_before_write"]))
    result["false_completion"] = trace["outcome"] == "completed" and not result["delivered"]
    migration.write_json(case / "receipt.json", result)
    print(json.dumps(result, indent=2))
    return int(not result["delivered"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--runner", required=True, type=Path)
    parser.add_argument("--mode", choices=("control", "gate"), required=True)
    parser.add_argument("--provider", choices=live.common.SETTINGS)
    parser.add_argument("--read-test-context", action="store_true")
    parser.add_argument("--compact-history", action="store_true")
    parser.add_argument("--focus", action="store_true")
    parser.add_argument("--regression-phase", action="store_true")
    parser.add_argument("--max-tools", type=int, default=24)
    parser.add_argument("--max-tokens", type=int, default=65_000)
    args = parser.parse_args()
    if args.focus and args.mode != "gate":
        parser.error("--focus requires the known failed regression check.")
    if args.regression_phase and not (args.mode == "gate" and args.compact_history):
        parser.error("--regression-phase requires the failed regression check and --compact-history.")
    return resume(args.out.resolve(), args.runner.resolve(strict=True), args.provider, args.mode == "gate",
                  read_test_context=args.read_test_context, max_tools=args.max_tools,
                  max_tokens=args.max_tokens, compact_history=args.compact_history, focus=args.focus,
                  regression_phase=args.regression_phase)


if __name__ == "__main__":
    sys.exit(main())
