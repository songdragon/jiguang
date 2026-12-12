"""Read H4 accounting after interruption without credentials, dispatch, or writes."""

from decimal import InvalidOperation
import json
import re

from metered_holdout import canonical
import phase_a as api
from shared import file_hash, read_json


def attempt_identity(row, currency):
    identity = tuple(row.get(key) for key in (
        "attempt", "request_sha256", "request_bytes", "reserved_input", "reserved_output",
        f"reserved_{currency.lower()}",
    ))
    attempt, digest, size, inp, out, fee = identity
    if (api.counter(attempt) is None or not isinstance(digest, str)
            or not re.fullmatch(r"[0-9a-f]{64}", digest)
            or any(api.counter(value) is None for value in (size, inp, out))):
        raise ValueError("Invalid attempt identity.")
    amount(fee)
    return identity


def amount(value):
    try:
        parsed = api.D(value) if isinstance(value, str) else api.D("NaN")
    except InvalidOperation as exc:
        raise ValueError("Invalid journal fee.") from exc
    if not parsed.is_finite() or parsed < 0:
        raise ValueError("Invalid journal fee.")
    return parsed


def start_record(root, identity):
    attempt, digest, size, inp, out, fee = identity
    path = root / f"request-{attempt:02d}.json"
    exists = path.exists()
    if exists and (path.stat().st_size != size or file_hash(path) != digest):
        raise ValueError("Recorded request bytes differ from the journal.")
    return {
        "attempt": attempt, "request_sha256": digest, "request_bytes": size,
        "request_body_verified": exists, "reserved_input_tokens": inp,
        "reserved_output_tokens": out, "reserved_fee": fee,
        "state": "reservation_only", "settled_fee_upper_bound": None, "held_reservation": fee,
    }


def finish_record(attempt, row, currency):
    fee = row.get(f"fee_{currency.lower()}")
    if fee is not None:
        amount(fee)
        if any(api.counter(row.get(key)) is None for key in ("input_tokens", "output_tokens")):
            raise ValueError("A settled attempt lacks input or output usage.")
        attempt.update(state="settled", settled_fee_upper_bound=fee, held_reservation=None)
    else:
        attempt["state"] = "finished_unsettled"
    for key in ("input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens"):
        if row.get(key) is not None and api.counter(row[key]) is None:
            raise ValueError(f"Invalid {key} in terminal journal row.")
        if key in row:
            attempt[key] = row[key]
    for key in ("result", "fee_source"):
        if api.checked_label(row.get(key)):
            attempt[key] = row[key]


def read_attempts(root, currency):
    path = root / "provider-journal.jsonl"
    attempts, pending = [], None
    if not path.exists():
        return attempts, False
    with path.open("rb") as stream:
        for line_number, line in enumerate(stream, 1):
            if not line.endswith(b"\n"):
                return attempts, True
            try:
                row = json.loads(line)
                if not isinstance(row, dict):
                    raise ValueError("Expected an attempt record.")
                identity = attempt_identity(row, currency)
                if row.get("kind") == "attempt_started":
                    if identity[0] != len(attempts) + 1 or (attempts and attempts[-1]["state"] != "settled"):
                        raise ValueError("Attempt sequence breaks the previous reservation.")
                    attempts.append(start_record(root, identity))
                    pending = identity
                elif row.get("kind") == "attempt_finished" and pending == identity:
                    finish_record(attempts[-1], row, currency)
                    pending = None
                else:
                    raise ValueError("Finish does not match an outstanding reservation.")
            except ValueError as exc:
                raise ValueError(f"{root.parent.name}/{root.name} journal line {line_number}: {exc}") from exc
    return attempts, False


def arm_locations(plan):
    bindings = {binding.model: binding.currency for binding in api.BINDINGS}
    models = plan.get("models")
    if not isinstance(models, list) or len(models) != len(bindings):
        raise ValueError("Invalid model bindings in the H4 manifest.")
    for row in models:
        if not isinstance(row, dict) or not isinstance(row.get("model"), str):
            raise ValueError("Invalid model binding in the H4 manifest.")
        model, arm_order = row["model"], row.get("arm_order")
        currency = bindings.pop(model, None)
        if (currency is None or row.get("currency") != currency
                or arm_order not in (["minimal", "jiguang"], ["jiguang", "minimal"])):
            raise ValueError("Invalid model binding in the H4 manifest.")
        for arm in arm_order:
            yield model, arm, currency


def audit_ledger(output):
    envelope = read_json(output / "manifest.json")
    plan = envelope.get("plan") if isinstance(envelope, dict) else None
    if not isinstance(plan, dict) or plan.get("case") != "H4" or plan.get("offline_only") is not False:
        raise ValueError("Expected an H4 execution manifest.")
    digest = api.digest(canonical(plan))
    if envelope.get("sha256") != digest:
        raise ValueError("H4 manifest digest does not match its contents.")
    spend = {currency: {"settled_upper_bound": api.D(0), "unsettled_reservations": api.D(0)}
             for currency in ("USD", "CNY")}
    arms = []
    for model, arm, currency in arm_locations(plan):
        attempts, partial = read_attempts(output / model / arm, currency)
        arms.append({"model": model, "arm": arm, "currency": currency, "attempts": attempts,
                     "incomplete_trailing_record": partial})
        for attempt in attempts:
            settled, held = attempt["settled_fee_upper_bound"], attempt["held_reservation"]
            spend[currency]["settled_upper_bound"] += api.D(settled or 0)
            spend[currency]["unsettled_reservations"] += api.D(held or 0)
    return {"manifest_sha256": digest, "arms": arms,
            "spend": {currency: {key: str(value) for key, value in totals.items()}
                      for currency, totals in spend.items()}}
