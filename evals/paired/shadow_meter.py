"""Compare a proxy's immutable final body and receipts with a read-only input meter."""

from dataclasses import dataclass
from decimal import Decimal
import json
import subprocess
import sys

import phase_a as api
from shared import OFFLINE, file_hash


DEFAULT_MARGIN_BPS = 1_000
DENSE_ASCII = "dense_ascii_single_turn"
GENERAL = "general"
# Scope the smaller buffer to the binding and thinking mode represented in the B1 samples.
DENSE_ASCII_PROFILES = {
    "deepseek-flash": ("enabled", 625),
    "glm-5.4": ("disabled", 650),
}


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
        reading["request_shape"] = request_shape(binding, body, reading)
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


@dataclass(frozen=True)
class InputEstimate:
    base: int
    included: int
    output_limit: int

    @classmethod
    def from_reading(cls, reading):
        estimate = reading.get("input", {})
        if not isinstance(estimate, dict):
            raise ValueError("invalid_shadow_meter_estimate")
        tokens = api.counter(estimate.get("tokens"))
        included = api.counter(estimate.get("uncertainty_tokens", 0))
        output = api.counter(reading.get("max_output_tokens"))
        if (estimate.get("method") != "rendered_input" or tokens is None or included is None
                or included > tokens or output is None or output < 1):
            raise ValueError("invalid_shadow_meter_estimate")
        return cls(tokens - included, included, output)

    def reserve(self, binding, rates_for, margin_bps):
        # Replace the buffer only when the shape policy requires a larger one.
        margin = (self.base * margin_bps + 9_999) // 10_000
        bounded_input = self.base + max(self.included, margin)
        fee = quote(rates_for(binding, bounded_input), bounded_input, self.output_limit)
        return Reservation(bounded_input, self.output_limit, fee)


def single_user_ascii_bytes(messages):
    if not isinstance(messages, list) or len(messages) != 1:
        return 0
    message, = messages
    if not isinstance(message, dict) or message.keys() != {"role", "content"} or message["role"] != "user":
        return 0
    content = message.get("content")
    if not isinstance(content, list):
        return 0
    size = 0
    for block in content:
        if not isinstance(block, dict) or block.keys() != {"type", "text"} or block["type"] != "text":
            return 0
        text = block.get("text")
        if not isinstance(text, str) or not text.isascii():
            return 0
        size += len(text)
    return size


def request_shape(binding, body, reading):
    profile = DENSE_ASCII_PROFILES.get(binding.model)
    if profile is None or binding.responses:
        return GENERAL
    request = json.loads(body)
    thinking, _ = profile
    if request.get("tool_choice") != {"type": "none"} or request.get("thinking") != {"type": thinking}:
        return GENERAL
    size = single_user_ascii_bytes(request.get("messages"))
    if size < 128 * 1024 or size * 10 < len(body) * 9:
        return GENERAL
    base = InputEstimate.from_reading(reading).base
    if 90 * size <= base * 100 <= 102 * size:
        return DENSE_ASCII
    return GENERAL


def billing_margin_bps(binding, reading):
    profile = DENSE_ASCII_PROFILES.get(binding.model)
    if profile is not None and not binding.responses and reading.get("request_shape") == DENSE_ASCII:
        return profile[1]
    return DEFAULT_MARGIN_BPS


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
    estimate = InputEstimate.from_reading(reading)
    margin_bps = billing_margin_bps(binding, reading)
    shadow = estimate.reserve(binding, rates_for, margin_bps)
    if shadow.output_tokens != legacy.output_tokens:
        raise ValueError("shadow_output_limit_mismatch")
    legacy_rates = rates_for(binding, legacy.input_tokens)
    if quote(legacy_rates, legacy.input_tokens, legacy.output_tokens) != legacy.fee:
        raise ValueError("legacy_reservation_tariff_mismatch")
    return {
        "meter": reading, "currency": binding.currency,
        "legacy": legacy.as_record(), "shadow": shadow.as_record(),
        "baseline_shadow": estimate.reserve(binding, rates_for, DEFAULT_MARGIN_BPS).as_record(),
        "shadow_margin_bps": margin_bps,
        "input_reservation_delta": shadow.input_tokens - legacy.input_tokens,
        "fee_reservation_delta": str(shadow.fee - legacy.fee),
        "observed": usage_comparison(shadow, usage, actual_fee),
    }
