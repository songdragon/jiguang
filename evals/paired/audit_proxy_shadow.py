"""Audit final proxy requests and established reservations from the frozen historical ledgers."""

import argparse
from datetime import datetime, timedelta
from decimal import Decimal
import json
import os
from pathlib import Path

import phase_a as api
import phase_b
import phase_c
from audit_shadow_holdouts import (
    C2_EVIDENCE, audit_c2_live, audit_cache_archive, base_tariff, c2_legacy_gate,
    read_journal, terminal_receipt,
)
from replay_recorded_phase_b import ARCHIVE_MANIFEST, ARCHIVE_SUMMARY, confirm_run_usage
from shadow_meter import Reservation, RustRequestMeter, compare, quote
from shared import file_hash, read_json, write_json


def legacy_reservation(row):
    return Reservation(row["reserved_input"], row["reserved_output"], Decimal(row["reserved_fee"]))


def phase_b_reservation_rates(binding, upper_input):
    if binding.responses:
        # The historical Sol tariff is a function of total input, irrespective of time.
        return api.tariff_for(binding, None, None, api.Usage(upper_input, 0, None, None))[0]
    # The B proxy reserves the peak tariff even when the receipt is discounted.
    return binding.tariff


def verify_journal(events, row):
    keys = ("request_sha256", "request_bytes", "estimated_input", "reserved_input",
            "reserved_output", "reserved_fee", "model", "currency")
    start = {key: row[key] for key in keys}
    expected = [{"kind": "attempt_started", "step": row["step"], **start},
                {"kind": "attempt_finished", **row}]
    calls = [event for event in events if event.get("step") == row["step"]
             and event["kind"] in {"attempt_started", "attempt_finished"}]
    if len(calls) != len(expected) or any(
        any(event.get(key) != value for key, value in match.items())
        for event, match in zip(calls, expected, strict=True)
    ):
        raise ValueError("archive_proxy_journal_mismatch")


def ledger_receipt(folder, binding, step):
    # B4 and B5 belong to the same resumed Run and share its archived event file.
    event_file, ordinal = ("B4", 2) if step == "B5" else (step, 1)
    events = read_journal(folder / f"{event_file}-events.jsonl")
    expected_run = [event["run"]["model"] for event in events if event["kind"] == "run_started"]
    expected_binding = {"model": binding.model, "endpoint": f"https://{binding.host}{binding.path}",
                        "provider": "responses" if binding.responses else "messages"}
    if len(expected_run) != 1 or any(expected_run[0].get(key) != value
                                     for key, value in expected_binding.items()):
        raise ValueError("archive_ledger_binding_mismatch")
    model_events = [event for event in events if event["kind"] in {"model_started", "model_finished"}]
    expected_count = 4 if event_file == "B4" else 2
    if len(model_events) != expected_count:
        raise ValueError("archive_ledger_attempt_count_mismatch")
    offset = (ordinal - 1) * 2
    start, finish = model_events[offset:offset+2]
    if (start["kind"] != "model_started" or start.get("attempt") != ordinal
            or finish["kind"] != "model_finished" or start["run_id"] != finish["run_id"]
            or start["seq"] + 1 != finish["seq"]):
        raise ValueError("archive_ledger_attempt_pair_mismatch")
    return start, finish


def verify_usage(folder, binding, row):
    step = row["step"]
    usage = terminal_receipt(binding, (folder / f"{step}.sse").read_bytes(), row, "provider_model")
    started, finished = ledger_receipt(folder, binding, step)
    reservation = started["token_reservation"]
    confirm_run_usage([finished], [{"historical_usage": row}])
    if reservation["output_tokens"] != row["reserved_output"]:
        raise ValueError("archive_ledger_output_reservation_mismatch")
    return usage, {"input_bytes": started["input_bytes"], "reservation": reservation,
                   "attempt": started["attempt"], "request_event_seq": started["seq"]}


def audit_attempt(meter, folder, gate, journal, row):
    verify_journal(journal, row)
    body = (folder / f"{row['step']}.request.json").read_bytes()
    reading = meter.measure(gate.binding, body, row["request_sha256"])
    if len(body) != row["request_bytes"]:
        raise ValueError("archive_final_request_size_mismatch")
    usage, core = verify_usage(folder, gate.binding, row)
    legacy = legacy_reservation(row)
    rerendered, reservation = gate.admit(row["step"], json.loads(body), row["estimated_input"])
    if rerendered != body or Reservation(*reservation) != legacy:
        raise ValueError("legacy_reservation_replay_mismatch")
    submitted = datetime.fromisoformat(row["started_at"])
    ended = submitted + timedelta(seconds=row["elapsed_seconds"])
    amount, _, tariff, excess = gate.settle(usage, submitted, ended)
    if amount != Decimal(row["fee"]) or tariff != row["tariff"] or excess:
        raise ValueError("legacy_settlement_replay_mismatch")
    comparison = compare(gate.binding, reading, legacy, phase_b_reservation_rates,
                         usage=usage, actual_fee=amount)
    input_cap = gate.limits[phase_b.STEPS.index(row["step"])]
    return {"step": row["step"], "legacy_proxy_estimate": row["estimated_input"],
            "core_ledger": core, "legacy_input_cap": input_cap,
            "baseline_shadow_exceeds_legacy_input_cap": comparison["baseline_shadow"]["input_tokens"] > input_cap,
            "shadow_reservation_exceeds_legacy_input_cap": comparison["shadow"]["input_tokens"] > input_cap,
            **comparison}


def audit_archive(archive, meter):
    if (file_hash(archive / "manifest.json") != ARCHIVE_MANIFEST
            or file_hash(archive / "summary.json") != ARCHIVE_SUMMARY):
        raise ValueError("unexpected_phase_b_archive")
    records = {entry["model"]: entry["requests"] for entry in read_json(archive / "summary.json")["models"]}
    pool = {currency: Decimal(0) for currency in phase_b.CURRENCY_CAP}
    runs = []
    for binding in api.BINDINGS:
        folder = archive / binding.model
        journal = read_journal(folder / "journal.jsonl")
        gate = phase_b.Gate(binding, pool)
        requests = [audit_attempt(meter, folder, gate, journal, row) for row in records[binding.model]]
        runs.append({"model": binding.model, "requests": requests})
    return runs


def audit_c2_preflight(body, meter):
    evidence = read_json(C2_EVIDENCE / "glm-c2-resume-preflight.json")["original_caps"]
    continuation = read_json(C2_EVIDENCE / "glm-c2-continuation.json")
    recorded = evidence["first_request"]
    binding = phase_c.BINDING
    reading = meter.measure(binding, body, recorded["request_sha256"])
    if len(body) != recorded["serialized_bytes"]:
        raise ValueError("c2_preflight_body_size_mismatch")
    limits = dict(continuation["limits"], input=1_080_000, output=120_000)
    gate = c2_legacy_gate(limits, continuation)
    request = json.loads(body)
    if api.wire(request) != body:
        raise ValueError("c2_preflight_wire_mismatch")
    try:
        gate.reserve(request, recorded["input_estimate"])
    except (api.StopStage, phase_c.ArmLimit) as error:
        if (str(error) != evidence["stop"] or gate.pending is not None
                or gate.attempts != continuation["prior_attempts"]):
            raise
    else:
        raise ValueError("c2_preflight_legacy_denial_changed")
    legacy_input = max(recorded["input_estimate"], len(body) + api.FRAMING_ALLOWANCE)
    if legacy_input != recorded["reserved_input"]:
        raise ValueError("c2_preflight_legacy_estimate_mismatch")
    output = recorded["max_output_tokens"]
    legacy = Reservation(legacy_input, output, quote(binding.tariff, legacy_input, output))
    row = compare(binding, reading, legacy, base_tariff)
    row["observed"]["status"] = "not_sent"
    return {"legacy_stop": evidence["stop"], "remaining_input": limits["input"] - gate.input,
            "actual_request_sent_in_preflight": False, "legacy_reservation_held": False, **row}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("archive", "meter", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--meter-sha256", required=True)
    parser.add_argument("--c2-body", type=Path)
    parser.add_argument("--cache-archive", type=Path, help="Frozen phase A cache probe archive.")
    parser.add_argument("--c2-live", type=Path, help="Recorded GLM-5.4 C2 continuation.")
    args = parser.parse_args()
    archive = args.archive.resolve(strict=True)
    output = args.output.resolve()
    archives = [path.resolve(strict=True) for path in (archive, args.cache_archive, args.c2_live)
                if path is not None]
    if output.exists() or any(output.is_relative_to(path) for path in archives):
        parser.error("Use a new report path outside all archives.")
    meter = RustRequestMeter(args.meter, args.meter_sha256)
    runs = audit_archive(archive, meter)
    report = {
        "schema": 1, "mode": "shadow_only", "model_service_requests": 0,
        "meter_sha256": meter.sha256, "archive_manifest_sha256": ARCHIVE_MANIFEST,
        "archive_summary_sha256": ARCHIVE_SUMMARY, "runs": runs,
    }
    if args.c2_body is not None:
        report["c2_preflight"] = audit_c2_preflight(args.c2_body.read_bytes(), meter)
    if args.cache_archive is not None:
        report["cache_probe_holdout"] = audit_cache_archive(args.cache_archive, meter)
    if args.c2_live is not None:
        report["coding_holdout"] = audit_c2_live(args.c2_live, meter)
    meter.verify_executable()
    os.umask(0o077)
    write_json(output, report)
    checked = runs + report.get("cache_probe_holdout", [])
    if "coding_holdout" in report:
        checked.append(report["coding_holdout"])
    print(f"Audited {sum(len(run['requests']) for run in checked)} historical requests without provider calls.")


if __name__ == "__main__":
    main()
