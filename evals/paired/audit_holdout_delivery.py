"""Audit delivery milestones from an existing H2 comparison without rerunning it."""

import argparse
import json
from pathlib import Path

from metered_holdout import canonical, grading_status
from phase_a import digest
from replay_holdout_behavior import CHECK, TEST
from replay_holdout_recovery import durable_events, file_changes
from shared import file_hash, read_json


def named_behavior(result, task, check):
    proof = result.get("verification_evidence")
    if not proof or proof.get("legacy") or proof.get("no_tests_executed"):
        return None
    snapshot = proof["before"]
    named = proof.get("cargo_test") or {}
    if (proof["task_revision"] != task["revision"] or proof["criterion_id"] != check["id"]
            or proof["argv"] != check["argv"] or named.get("name") != TEST
            or not snapshot or snapshot != proof.get("after") or snapshot != proof.get("isolated_input")):
        return None
    if result["status"] == "ok" and proof["exit_code"] == 0 and named["status"] == "passed":
        return "passed", proof
    if result["status"] == "error" and proof["exit_code"] not in (None, 0) and named["status"] == "not_passed":
        return "failed", proof
    return None


def scan_run(events, task):
    start = events[0]
    if (start["kind"] != "run_started" or start["run"]["task_revision"] != task["revision"]
            or any(event["run_id"] != start["run_id"] for event in events)):
        raise ValueError("Expected one run of the frozen task revision.")
    check, = (item for item in task["acceptance_criteria"] if item["id"] == CHECK)
    baseline = start["run"]["baseline"]
    attempt = 0
    batches, opened = {}, {}
    writes, checks, gaps = [], [], []
    for event in events:
        kind = event["kind"]
        point = {"seq": event["seq"], "attempt": attempt,
                 "elapsed_ms": event["at_ms"] - start["at_ms"]}
        if kind == "model_started":
            attempt = event["attempt"]
        elif kind == "tool_batch_accepted":
            batches[event["batch_id"]] = event
        elif kind == "tool_started":
            intent = event["intent"]
            batch = batches.get(intent.get("batch_id"), {})
            planned = batch.get("calls", [])
            if intent.get("replay") or batch.get("assistant_replay"):
                origin = "model"
            elif len(planned) == 1 and planned[0]["execution_id"] == intent["execution_id"]:
                # On this native-protocol runner every model function has a replay ID.
                origin = "runtime"
            else:
                origin = "unknown"
            opened[intent["execution_id"]] = (intent, attempt, origin)
        elif kind == "tool_finished":
            intent, issued_at, origin = opened.pop(event["execution_id"])
            result = event["result"]
            point.update(issued_at_attempt=issued_at, origin=origin)
            edits = (result.get("verification") or {}).get("recovered_file_edits")
            edits = file_changes(intent) if edits is None else edits
            if result["status"] == "ok" and any(edit["before"] != edit["after"] for edit in edits):
                writes.append(point)
            if intent["call"]["tool"] == "verify" and intent["call"]["criterion_id"] == CHECK:
                signal = named_behavior(result, task, check)
                if signal:
                    status, proof = signal
                    point["snapshot_fingerprint"] = proof["before"]["fingerprint"]
                    checks.append((point, status, proof))
        elif kind == "completion_evaluated" and event["missing"]:
            gaps.append(dict(point, missing=event["missing_checks"],
                             snapshot_fingerprint=event["snapshot"]["fingerprint"]))
    return baseline, writes, checks, gaps


def repair_usage(failed, passed, receipts):
    lower, upper = failed["attempt"], passed["attempt"]
    interval = [row for row in receipts if lower < row["attempt"] <= upper]
    if ([row["attempt"] for row in interval] != list(range(lower + 1, upper + 1))
            or any(not row["terminal"] or row.get("input_tokens") is None
                   or row.get("output_tokens") is None for row in interval)):
        return None
    return {"requests": len(interval), "input_tokens": sum(row["input_tokens"] for row in interval),
            "output_tokens": sum(row["output_tokens"] for row in interval)}


def audit_run(events, task, row):
    if events[0]["run"]["model"]["model"] != row["model"]:
        raise ValueError("Durable run used a different model binding.")
    baseline, writes, checks, gaps = scan_run(events, task)
    end = events[-1]
    report = end["report"] if end["kind"] == "run_settled" else None
    if row["outcome"] is not None and (report is None or report["outcome"] != row["outcome"]):
        raise ValueError("Terminal event does not match the recorded run outcome.")
    first_write = next(iter(writes), None)
    changed = [(point, status, proof) for point, status, proof in checks
               if first_write and first_write["seq"] < point["seq"] and proof["before"] != baseline]
    first_pass = next((point for point, status, _ in changed if status == "passed"), None)
    failed = [point for point, status, _ in changed if status == "failed"]
    checked = (report or {}).get("verified_checks", [])
    current = (report or {}).get("workspace_snapshot")
    final_pass = next((point for point, status, proof in reversed(changed)
                       if status == "passed" and proof["after"] == current
                       and any(item.get("evidence") == proof and item["criterion_id"] == CHECK
                               for item in checked)), None)
    independent = row.get("independent_status", "not_graded")
    missing = None
    shadow = "not_observed"
    if (report and report["outcome"] == "completed" and current is not None and not row["stage_stop"]
            and "missing_checks" in report):
        missing = report["missing_checks"]
        shadow = "would_reject" if missing else "would_allow"
    last_repairable_failure = next((point for point in reversed(failed)
                                    if final_pass and point["seq"] < final_pass["seq"]), None)
    repair_write = next((point for point in writes if last_repairable_failure
                         and last_repairable_failure["seq"] < point["seq"] < final_pass["seq"]), None)
    repaired_after_gap = bool(
        repair_write and independent == "passed" and shadow == "would_allow"
        and any(gap["seq"] < last_repairable_failure["seq"]
                and gap["snapshot_fingerprint"] == last_repairable_failure["snapshot_fingerprint"]
                and any(item["criterion_id"] == CHECK for item in gap["missing"]) for gap in gaps)
    )
    return {
        "baseline_behavior_failed": any(
            status == "failed" and proof["before"] == baseline
            and (not first_write or point["seq"] < first_write["seq"])
            for point, status, proof in checks
        ),
        "first_disk_edit": first_write,
        "first_changed_behavior_pass": first_pass,
        "final_changed_behavior_pass": final_pass,
        "failed_changed_behavior_checks": failed,
        "closeout_gaps": gaps,
        "shadow_completion": shadow,
        "shadow_missing_checks": missing,
        "repair_after_closeout_gap": repaired_after_gap,
        "post_failure_to_pass_usage": (repair_usage(last_repairable_failure, final_pass, row["request_receipts"])
                                       if repair_write else None),
    }


def audit_arm(root, case, row):
    captured = root / "events.jsonl"
    grade = row.get("independent")
    if (file_hash(root / "candidate.patch") != row["patch_sha256"]
            or (grade is None and row.get("independent_status") is not None)
            or (grade is not None and (grade["patch_sha256"] != row["patch_sha256"]
                                       or grading_status(grade) != row["independent_status"]))):
        raise ValueError("Candidate or grade does not match the recorded patch.")
    saved = read_json(root / "result.json")
    if any(row.get(key) != value for key, value in saved.items()):
        raise ValueError("Arm result differs from the comparison summary.")
    result = {key: row.get(key) for key in ("model", "arm", "outcome", "stage_stop", "requests",
                                           "input_tokens", "output_tokens", "independent_status",
                                           "patch_sha256")}
    if captured.exists():
        events = [json.loads(line) for line in captured.read_text().splitlines()]
        task_id = f"engineering-{case}"
        if not events or any(event["task_id"] != task_id for event in events):
            raise ValueError("Captured events do not match the frozen task.")
        ledger = durable_events(root, task_id, driver_exited=True)
        if (not ledger or ledger[0]["kind"] != "task_created"
                or ledger[1:1 + len(events)] != events):
            raise ValueError("Captured events differ from the durable ledger.")
        if ledger[1:] == events:
            return dict(result, trace="matched", **audit_run(events, ledger[0]["task"], row))
    if row["stage_stop"] is None:
        raise ValueError("Settled arm has an incomplete trace.")
    return dict(result, trace="incomplete")


def audit_comparison(root, expected_digest):
    envelope = read_json(root / "manifest.json")
    plan = envelope["plan"]
    summary_file = root / "summary.json"
    summary = read_json(summary_file)
    if (digest(canonical(plan)) != expected_digest or envelope["sha256"] != expected_digest
            or summary["manifest_sha256"] != expected_digest
            or file_hash(root / "candidate-driver") != plan["inputs_sha256"]["driver"]):
        raise ValueError("Comparison artifacts do not match the pinned plan and candidate.")
    expected = {(model["model"], arm) for model in plan["models"] for arm in model["arm_order"]}
    rows = summary["runs"]
    identities = {(row["model"], row["arm"]) for row in rows}
    unstarted = {(item["model"], item["arm"]) for item in summary["unstarted_arms"]}
    if (len(identities) != len(rows) or not identities <= expected
            or len(unstarted) != len(summary["unstarted_arms"]) or expected - identities != unstarted):
        raise ValueError("Comparison does not account for each planned arm exactly once.")
    runs = [audit_arm(root / row["model"] / row["arm"], plan["case"], row) for row in rows]
    return {"schema": 1, "case": plan["case"], "manifest_sha256": expected_digest,
            "source_summary_sha256": file_hash(summary_file), "offline": summary["offline"],
            "runs": runs, "unstarted_arms": summary["unstarted_arms"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("comparison", type=Path)
    parser.add_argument("--manifest-sha256", required=True)
    args = parser.parse_args()
    print(json.dumps(audit_comparison(args.comparison.resolve(), args.manifest_sha256),
                     ensure_ascii=False, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
