"""Read-only checks on cache probes and the GLM C2 coding continuation."""

from datetime import datetime, timedelta
from decimal import Decimal
import json
from pathlib import Path

import phase_a as api
import phase_c
from replay_stage_c import decode
from shadow_meter import Reservation, compare
from shared import file_hash, read_json


C2_EVIDENCE = (Path(__file__).resolve().parents[2] / "docs" / "tasks"
               / "JG-0235-tool-validation-recovery" / "evidence")
ARCHIVE_A_MANIFEST = "68174bd9eb0bd0a6e15ff8b422a98089d50062cce362e823add23d1e42ae86b3"
ARCHIVE_A_SUMMARY = "dba0e97f8a8c33e3890dc65f6a3688ecbb2e28d2abac9e79645b05c990dbbd55"
C2_EVENTS = "6e2f133e34e60012e55e77baa1eebda8cfaf4817fd8535c0341a2a7a1ca99a66"


def read_journal(path):
    return [json.loads(line) for line in path.read_bytes().splitlines()]


def terminal_receipt(binding, raw_sse, row, model_field):
    receipt = decode(binding, raw_sse)
    usage = phase_c.terminal_usage(binding, receipt)
    expected = api.Usage(row["input_tokens"], row["output_tokens"],
                         row["cache_read_tokens"], row["cache_write_tokens"])
    if usage != expected or receipt.model != row[model_field]:
        raise ValueError("archive_terminal_receipt_mismatch")
    return usage


def base_tariff(binding, _upper_input):
    return binding.tariff


def audit_cache_probe(archive, meter, binding, gate, record):
    stem = f"{binding.model}-{record['step']}"
    body = (archive / f"{stem}.request.json").read_bytes()
    reading = meter.measure(binding, body, record["request_sha256"])
    request = json.loads(body)
    match = gate.admit(record["step"], request, record["local_estimated_input"])
    legacy = Reservation(record["reserved_input"], record["reserved_output"], Decimal(record["reserved_cost"]))
    if Reservation(*match) != legacy or api.wire(request) != body:
        raise ValueError("cache_probe_legacy_reservation_mismatch")
    usage = terminal_receipt(binding, (archive / f"{stem}.sse").read_bytes(), record, "response_model")
    start = datetime.fromisoformat(record["started_at"])
    tariff, name = api.tariff_for(binding, start, start + timedelta(seconds=record["elapsed_seconds"]), usage)
    fee, _, stop = gate.settle(usage, tariff)
    if stop is not None or fee != Decimal(record["fee"]) or name != record["tariff"]:
        raise ValueError("cache_probe_legacy_settlement_mismatch")
    return {"step": record["step"], **compare(binding, reading, legacy, base_tariff,
                                            usage=usage, actual_fee=fee)}


def audit_cache_archive(archive, meter):
    if (file_hash(archive / "manifest.json") != ARCHIVE_A_MANIFEST
            or file_hash(archive / "summary.json") != ARCHIVE_A_SUMMARY):
        raise ValueError("unexpected_phase_a_archive")
    models = read_json(archive / "summary.json")["models"]
    pool = dict.fromkeys(api.AUTHORIZED_CAPS, Decimal(0))
    runs = []
    for ledger, binding in zip(models, api.BINDINGS, strict=True):
        if ledger["model"] != binding.model or tuple(row["step"] for row in ledger["requests"]) != api.STEPS:
            raise ValueError("archive_cache_probe_order_mismatch")
        gate = api.Gate(binding, pool)
        requests = [audit_cache_probe(archive, meter, binding, gate, row) for row in ledger["requests"]]
        runs.append({"model": binding.model, "requests": requests})
    return runs


def c2_legacy_gate(limits, evidence):
    spent = Decimal(evidence["prior_fee_cny"])
    return phase_c.Gate(limits, {"held_and_spent": spent}, attempts=evidence["prior_attempts"],
                        input=evidence["prior_tokens"]["input"], output=evidence["prior_tokens"]["output"],
                        cost=spent, currency_cap=Decimal(evidence["currency_cap"]))


def audit_c2_attempt(archive, meter, gate, expected, journal, ledger_event):
    attempt = expected["attempt"]
    journal_fields = ("attempt", "request_sha256", "reserved_cny", "fee_cny", "terminal")
    if any(journal[key] != expected[key] for key in journal_fields):
        raise ValueError("archive_c2_attempt_mismatch")
    body = (archive / f"request-{attempt}.json").read_bytes()
    binding = phase_c.BINDING
    reading = meter.measure(binding, body, expected["request_sha256"])
    response = (archive / f"response-{attempt}.sse").read_bytes()
    if api.digest(response) != expected["response_sha256"]:
        raise ValueError("archive_c2_response_digest_mismatch")
    usage = terminal_receipt(binding, response, expected, "model")
    if ledger_event.get("error") is not None or ledger_event.get("usage") != {
        "input_tokens": usage.input, "output_tokens": usage.output,
    }:
        raise ValueError("archive_c2_ledger_usage_mismatch")
    if ledger_event.get("cache_usage") != {"read_tokens": usage.read, "written_tokens": usage.write}:
        raise ValueError("archive_c2_ledger_cache_mismatch")
    legacy = Reservation(journal["reserved_input"], journal["reserved_output"], Decimal(expected["reserved_cny"]))
    sent, saved = gate.reserve(json.loads(body), journal["input_estimated"])
    if sent != body or Reservation(*saved) != legacy or gate.attempts != attempt:
        raise ValueError("coding_legacy_reservation_mismatch")
    fee, _, exceeded = gate.settle(usage)
    if exceeded or fee != Decimal(expected["fee_cny"]):
        raise ValueError("coding_legacy_settlement_mismatch")
    return {"attempt": attempt, **compare(binding, reading, legacy, base_tariff,
                                         usage=usage, actual_fee=fee)}


def audit_c2_live(archive, meter):
    evidence = read_json(C2_EVIDENCE / "glm-c2-continuation.json")
    if file_hash(archive / "events.jsonl") != C2_EVENTS:
        raise ValueError("unexpected_c2_archive")
    gate = c2_legacy_gate(evidence["limits"], evidence)
    journal = [row for row in read_journal(archive / "provider-journal.jsonl")
               if row["kind"] == "attempt_finished"]
    events = [row for row in read_journal(archive / "events.jsonl") if row["kind"] == "model_finished"]
    rows = [audit_c2_attempt(archive, meter, gate, expected, proxy, event)
            for expected, proxy, event in zip(evidence["requests"], journal, events, strict=True)]
    if gate.attempts != evidence["cumulative_requests"] or gate.cost != Decimal(evidence["cumulative_fee_cny"]):
        raise ValueError("archive_c2_balance_mismatch")
    return {"model": evidence["model"], "requests": rows}
