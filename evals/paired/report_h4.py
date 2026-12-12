"""Report delivery and metering from an existing H4 output directory."""

import argparse
from decimal import Decimal
from itertools import takewhile
import json
from pathlib import Path

from audit_holdout_delivery import audit_comparison
from h4_journal import amount, arm_locations, read_attempts
from metered_holdout import canonical
from phase_a import digest
from replay_holdout_recovery import durable_events
from shared import read_json


TOKEN_FIELDS = ("input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens")
STOP_KINDS = {
    "per_request_or_attempt_cap": "evaluation_budget_stop",
    "directional_token_cap": "evaluation_budget_stop",
    "currency_cap": "evaluation_budget_stop",
    "wallclock_cap": "evaluation_budget_stop",
    "combined_currency_cap": "evaluation_budget_stop",
    "missing_total_usage": "usage_unsettled",
    "unknown_usage_reservation_held": "usage_unsettled",
    "reported_usage_exceeded_reservation": "reported_usage_exceeded_reservation",
    "candidate_meter_mismatch": "metering_disagreement",
    "native_receipt_mismatch": "metering_disagreement",
}


def forwarded_input(root, model, attempt):
    if not attempt["request_body_verified"]:
        return None
    raw = (root / f"request-{attempt['attempt']:02d}.json").read_bytes()
    if digest(raw) != attempt["request_sha256"]:
        raise ValueError("Forwarded request changed during the report.")
    body = json.loads(raw)
    if not isinstance(body, dict) or body.get("model") != model:
        raise ValueError("Forwarded request uses a different model.")
    routes = ("model", "tools", "tool_choice", "prompt_cache_key", "prompt_cache_options")
    if model == "gpt-6.2-sol":
        keys = (*routes, "reasoning", "text")
        # Sol's top-level instructions follow its input. Compare the input items here.
        history = body["input"]
    else:
        keys = (*routes, "system", "thinking", "output_config")
        history = [(message["role"], block) for message in body["messages"]
                   for block in (message["content"] if isinstance(message["content"], list)
                                 else [message["content"]])]
    return {key: body.get(key) for key in keys}, history


def shared_forwarded_blocks(previous, current):
    if previous is None or current is None:
        return None
    old_frame, old_history = previous
    frame, history = current
    count = sum(1 for _ in takewhile(lambda pair: pair[0] == pair[1], zip(old_history, history)))
    return {"changed_framing_fields": sorted(key for key in frame if old_frame.get(key) != frame[key]),
            "matching_input_blocks": count}


def runtime_turns(root, attempts, *, complete):
    events = durable_events(root, "engineering-H4", driver_exited=True)
    start, = (event["run"] for event in events if event["kind"] == "run_started")
    turns, checkpoint = [], None
    for event in events:
        if event["kind"] == "context_checkpointed":
            value = event["checkpoint"]
            checkpoint = {key: value[key] for key in ("reason", "through_exchange", "native_history_start")}
        elif event["kind"] == "model_started":
            turns.append({
                "attempt": event["attempt"], "event_seq": event["seq"],
                "candidate_input_bytes": event["input_bytes"],
                "token_reservation": event.get("token_reservation"),
                "candidate_prefix": event.get("cache_prefix"), "checkpoint": checkpoint,
            })
    finishes = [event for event in events if event["kind"] == "model_finished"]
    if complete and (len(turns) != len(attempts) or len(finishes) != len(attempts)):
        raise ValueError("Settled provider attempts do not match the durable model turn count.")
    if len(attempts) > len(turns) or len(finishes) > len(turns):
        raise ValueError("Recorded attempts outnumber the durable model starts.")
    for index, (turn, attempt) in enumerate(zip(turns, attempts)):
        if turn["attempt"] != attempt["attempt"]:
            raise ValueError("Provider attempt order differs from the durable model turns.")
        if index >= len(finishes) or attempt["state"] != "settled":
            turn["usage_cross_checked"] = False
            continue
        finish = finishes[index]
        usage = finish.get("usage") or {}
        if (turn["event_seq"] >= finish["seq"]
                or (index + 1 < len(turns) and finish["seq"] >= turns[index + 1]["event_seq"])
                or any(usage.get(key) != attempt.get(key) for key in TOKEN_FIELDS[:2])):
            if not complete:
                turn["usage_cross_checked"] = False
                continue
            raise ValueError("Provider usage does not match the durable model turn.")
        cached = finish.get("cache_usage") or {}
        turn["usage_cross_checked"] = (cached.get("read_tokens"), cached.get("written_tokens")) == (
            attempt.get("cache_read_tokens"), attempt.get("cache_write_tokens"),
        )
        if complete and not turn["usage_cross_checked"]:
            raise ValueError("Provider cache usage does not match the durable model turn.")
    policy = start["budget"].get("model_policy") or {}
    return {"window": policy.get("window"), "task_token_cap": start["budget"].get("task_tokens"),
            "turns": turns}


def turn_report(root, model, attempts, *, trace_matched=False, complete=False):
    runtime = runtime_turns(root, attempts, complete=complete) if trace_matched else None
    timeline, prior = [], None
    for index, attempt in enumerate(attempts):
        current = forwarded_input(root, model, attempt)
        timeline.append({
            **attempt,
            "forwarded_prefix": shared_forwarded_blocks(prior, current),
            "runtime": runtime["turns"][index] if runtime else None,
        })
        prior = current
    return {"effective_window": runtime["window"] if runtime else None,
            "runtime_task_token_cap": runtime["task_token_cap"] if runtime else None,
            "runtime_starts_without_provider_record": runtime["turns"][len(attempts):] if runtime else [],
            "attempts": timeline}


def delivery_status(audited):
    if stop := audited["stage_stop"]:
        return STOP_KINDS.get(stop, "evaluation_stopped")
    outcome, grade = audited["outcome"], audited["independent_status"]
    if audited["trace"] != "matched" or outcome is None:
        return "run_evidence_incomplete"
    if outcome == "budget_exhausted":
        return "runtime_budget_exhausted"
    if outcome in ("cancelled", "interrupted"):
        return "run_interrupted"
    if grade not in ("passed", "failed"):
        return "judge_unconfirmed"
    if grade == "failed":
        return "false_completion" if outcome == "completed" else "ended_without_accepted_patch"
    if outcome != "completed":
        return "accepted_patch_run_incomplete"
    if not audited["final_changed_behavior_pass"] or audited["shadow_completion"] != "would_allow":
        return "accepted_patch_missing_delivery_evidence"
    return "verified_delivery"


def journal_totals(attempts, partial):
    settled = [item for item in attempts if item["state"] == "settled"]
    fields = {key: [item.get(key) for item in settled] for key in TOKEN_FIELDS}
    last = attempts[-1] if attempts else {}
    return {
        "recorded_attempts": len(attempts),
        "settled_attempts": len(settled),
        "incomplete_trailing_record": partial,
        "last_attempt_state": last.get("state"),
        "last_attempt_result": last.get("result"),
        "tokens": {key: sum(values) if values and None not in values else None
                   for key, values in fields.items()},
        "settled_fee_upper_bound": str(sum(
            (amount(item["settled_fee_upper_bound"]) for item in settled), Decimal(0))),
        "recorded_held_reservation": str(sum(
            (amount(item["held_reservation"]) for item in attempts
             if item["held_reservation"] is not None), Decimal(0))),
    }


def matched_receipt(receipt, attempt, currency):
    keys = ("attempt", "request_sha256", "request_bytes", *TOKEN_FIELDS)
    return (all(receipt.get(key) == attempt.get(key) for key in keys)
            and receipt.get(f"fee_{currency.lower()}") == attempt["settled_fee_upper_bound"])


def confirm_settlement(row, attempts, partial, totals, currency):
    # A pre-dispatch I/O error may stop an arm before the reservation reaches the journal.
    if row["stage_stop"]:
        return False
    receipts = row["request_receipts"]
    if (partial or len(receipts) != len(attempts) or row["requests"] != len(attempts)
            or any(item["state"] != "settled" or not item["request_body_verified"] for item in attempts)):
        raise ValueError("Settled arm has incomplete request or journal records.")
    if (not all(matched_receipt(receipt, attempt, currency) for receipt, attempt in zip(receipts, attempts))
            or row["input_tokens"] != (totals["tokens"]["input_tokens"] or 0)
            or row["output_tokens"] != (totals["tokens"]["output_tokens"] or 0)
            or amount(row["settled_fee_upper_bound"]) != amount(totals["settled_fee_upper_bound"])
            or row["held_fee"] is not None):
        raise ValueError("Settled arm disagrees with the provider journal.")
    return True


def confirm_grade(root, row):
    grade = row.get("independent")
    if grade is None:
        return
    directory = (root / row["independent_directory"]).resolve()
    if (directory.parent != root / "independent"
            or read_json(directory / "result.json") != grade):
        raise ValueError("Comparison summary disagrees with the independent judge record.")


def report_arm(root, identity, row, audited, summary_complete, include_turns):
    model, arm, currency = identity
    arm_root = root / model / arm
    attempts, partial = read_attempts(arm_root, currency)
    usage = journal_totals(attempts, partial)
    result = {"model": model, "arm": arm, "currency": currency, "provider_journal": usage}
    if row is None:
        # A driver can write a reservation before publishing the arm summary.
        status = "journal_only" if attempts or partial else (
            "unstarted" if summary_complete else "no_recorded_attempts"
        )
        if include_turns:
            result["turn_report"] = turn_report(arm_root, model, attempts)
        return dict(result, status=status, measurement_complete=False)

    confirm_grade(root, row)
    settled = confirm_settlement(row, attempts, partial, usage, currency)
    if include_turns:
        result["turn_report"] = turn_report(
            arm_root, model, attempts, trace_matched=audited["trace"] == "matched", complete=settled,
        )
    return dict(result, status=delivery_status(audited), measurement_complete=settled,
                outcome=audited["outcome"], independent_status=audited["independent_status"],
                stage_stop=audited["stage_stop"], trace=audited["trace"],
                resolved_model=row.get("resolved_model"),
                patch_bytes=(root / model / arm / "candidate.patch").stat().st_size,
                patch_sha256=audited["patch_sha256"],
                first_disk_edit=audited.get("first_disk_edit"),
                first_changed_behavior_pass=audited.get("first_changed_behavior_pass"),
                final_changed_behavior_pass=audited.get("final_changed_behavior_pass"),
                missing_checks=audited.get("shadow_missing_checks"))


def pair_result(first, second):
    arms = {row["arm"]: row for row in (first, second)}
    minimal, jiguang = arms["minimal"], arms["jiguang"]
    result = {"model": minimal["model"], "minimal": minimal["status"], "jiguang": jiguang["status"]}
    if not all(row["status"] == "verified_delivery" and row["measurement_complete"] for row in arms.values()):
        return dict(result, paired_delivery_deltas=None, comparison_gap="delivery_or_metering_incomplete")
    if not minimal["resolved_model"] or minimal["resolved_model"] != jiguang["resolved_model"]:
        return dict(result, paired_delivery_deltas=None, comparison_gap="same_resolved_model_unconfirmed")
    base, candidate = [row["provider_journal"] for row in (minimal, jiguang)]
    tokens = {key: candidate["tokens"][key] - base["tokens"][key]
              if candidate["tokens"][key] is not None and base["tokens"][key] is not None else None
              for key in TOKEN_FIELDS}
    return dict(result, paired_delivery_deltas=dict(
        requests=candidate["settled_attempts"] - base["settled_attempts"],
        fee_upper_bound=str(amount(candidate["settled_fee_upper_bound"])
                            - amount(base["settled_fee_upper_bound"])),
        currency=minimal["currency"], **tokens))


def read_summary(path, offline):
    if not path.is_file():
        return {}, None, "missing"
    raw = path.read_bytes()
    try:
        summary = json.loads(raw)
    except (UnicodeDecodeError, json.JSONDecodeError):
        # A process can exit while writing the summary. The request journal is independent.
        return {}, None, "unreadable"
    if not isinstance(summary, dict):
        return {}, None, "unreadable"
    final_key = "passed" if offline else "batch_finished"
    state = "complete" if type(summary.get(final_key)) is bool else "unfinalized"
    return summary, digest(raw), state


def report_directory(root, expected_digest, *, include_turns=False):
    root = root.resolve()
    envelope = read_json(root / "manifest.json")
    plan = envelope["plan"]
    offline = plan["offline_only"]
    if (plan["case"] != "H4" or type(offline) is not bool
            or envelope["sha256"] != expected_digest or digest(canonical(plan)) != expected_digest):
        raise ValueError("Expected the sealed H4 manifest for this directory.")
    summary, summary_sha, summary_state = read_summary(root / "summary.json", offline)
    final = summary_state == "complete"
    rows, traces = {}, {}
    if final:
        audit = audit_comparison(root, expected_digest)
        if audit["offline"] != offline or audit["source_summary_sha256"] != summary_sha:
            raise ValueError("H4 summary changed during the report or has the wrong mode.")
        rows = {(row["model"], row["arm"]): row for row in summary["runs"]}
        traces = {(row["model"], row["arm"]): row for row in audit["runs"]}
    arms = [report_arm(root, identity, rows.get(identity[:2]), traces.get(identity[:2]), final, include_turns)
            for identity in arm_locations(plan)]
    return {"schema": 1, "manifest_sha256": expected_digest, "offline": offline,
            "summary_state": summary_state, "stage_stop": summary.get("stage_stop"),
            "arms": arms, "pairs": [pair_result(*pair) for pair in zip(arms[::2], arms[1::2], strict=True)]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("comparison", type=Path)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--turns", action="store_true", help="Include numbered budget and cache observations.")
    args = parser.parse_args()
    try:
        report = report_directory(args.comparison, args.manifest_sha256, include_turns=args.turns)
    except (OSError, ValueError, KeyError) as exc:
        parser.error(str(exc))
    print(json.dumps(report, ensure_ascii=False, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
