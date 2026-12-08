"""Compare a proxy's immutable final body and receipts with a read-only input meter."""

from dataclasses import dataclass
from decimal import Decimal
import json
import subprocess
import sys

import phase_a as api
from shared import OFFLINE, file_hash


class RustRequestMeter:
    def __init__(self, executable, expected_sha256):
        self.executable = executable.resolve(strict=True)
        self.sha256 = expected_sha256
        self.verify_executable()

    def verify_executable(self):
        if file_hash(self.executable) != self.sha256:
            raise ValueError("shadow_meter_build_mismatch")

    def measure(self, binding, body, expected_sha256):
        if api.digest(body) != expected_sha256:
            raise ValueError("final_request_digest_mismatch")
        self.verify_executable()
        sandbox = OFFLINE if sys.platform == "darwin" else ()
        result = subprocess.run(
            [*sandbox, str(self.executable), binding.model],
            input=body, capture_output=True, timeout=20, env={},
        )
        self.verify_executable()
        if result.returncode != 0:
            raise ValueError("shadow_meter_failed")
        try:
            reading = json.loads(result.stdout)
        except ValueError:
            raise ValueError("invalid_shadow_meter_reply") from None
        protocol = "responses" if binding.responses else "messages"
        expected = {
            "schema": 1, "model": binding.model, "protocol": protocol,
            "endpoint": f"https://{binding.host}{binding.path}",
            "request_bytes": len(body), "request_sha256": expected_sha256,
        }
        if not isinstance(reading, dict) or any(reading.get(key) != value for key, value in expected.items()):
            raise ValueError("shadow_meter_wire_binding_mismatch")
        return reading


@dataclass(frozen=True)
class Reservation:
    input_tokens: int
    output_tokens: int
    fee: Decimal

    def as_record(self):
        return {"input_tokens": self.input_tokens, "output_tokens": self.output_tokens,
                "fee": str(self.fee)}


def quote(rates, input_tokens, output_tokens):
    return (input_tokens * max(rates[:3]) + output_tokens * rates[3]) / 1_000_000


def shadow_reservation(binding, reading, rates_for):
    """A reproducible experimental bound, which may be below actual vendor usage."""
    estimate = reading["input"]
    tokens = api.counter(estimate.get("tokens"))
    included = api.counter(estimate.get("uncertainty_tokens", 0))
    output = api.counter(reading.get("max_output_tokens"))
    if (estimate.get("method") != "rendered_input" or tokens is None or included is None
            or included > tokens or output is None or output < 1):
        raise ValueError("invalid_shadow_meter_estimate")
    base = tokens - included
    # Include the larger of the existing padding and a 10% billing buffer once.
    bounded_input = base + max(included, (base + 9) // 10)
    fee = quote(rates_for(binding, bounded_input), bounded_input, output)
    return Reservation(bounded_input, output, fee)


def usage_comparison(shadow, usage, actual_fee):
    if (usage is None) != (actual_fee is None):
        raise ValueError("incomplete_settlement")
    if usage is None:
        return {"status": "unsettled", "input_overrun": None,
                "output_overrun": None, "fee_overrun": None}
    return {
        "status": "settled", "input_overrun": max(0, usage.input - shadow.input_tokens),
        "output_overrun": max(0, usage.output - shadow.output_tokens),
        "fee_overrun": str(max(Decimal(0), actual_fee - shadow.fee)),
        "input_tokens": usage.input, "output_tokens": usage.output,
        "cache_read_tokens": usage.read, "cache_write_tokens": usage.write,
        "fee": str(actual_fee),
    }


def compare(binding, reading, legacy, rates_for, *, usage=None, actual_fee=None):
    shadow = shadow_reservation(binding, reading, rates_for)
    if shadow.output_tokens != legacy.output_tokens:
        raise ValueError("shadow_output_limit_mismatch")
    legacy_rates = rates_for(binding, legacy.input_tokens)
    if quote(legacy_rates, legacy.input_tokens, legacy.output_tokens) != legacy.fee:
        raise ValueError("legacy_reservation_tariff_mismatch")
    return {
        "meter": reading, "currency": binding.currency,
        "legacy": legacy.as_record(), "shadow": shadow.as_record(),
        "input_reservation_delta": shadow.input_tokens - legacy.input_tokens,
        "fee_reservation_delta": str(shadow.fee - legacy.fee),
        "observed": usage_comparison(shadow, usage, actual_fee),
    }
