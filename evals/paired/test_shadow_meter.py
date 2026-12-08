from decimal import Decimal
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import audit_proxy_shadow as audit
import metered_c2
import phase_a as api
from shadow_meter import DENSE_ASCII, GENERAL, Reservation, RustRequestMeter, compare, quote, request_shape
from shared import file_hash


SOL, FLASH, GLM = api.BINDINGS


def reading(tokens, uncertainty, output=64):
    return {"input": {"tokens": tokens, "method": "rendered_input", "uncertainty_tokens": uncertainty},
            "max_output_tokens": output}


def reservation(binding, input_tokens, output_tokens, rates_for=metered_c2.rate_bound):
    return Reservation(input_tokens, output_tokens, quote(rates_for(binding, input_tokens),
                                                         input_tokens, output_tokens))


class ShadowMeterTest(unittest.TestCase):
    def test_dense_ascii_near_window_buffer_covers_history_without_clipping_to_cap(self):
        cases = (
            (FLASH, 995_506, 58_545, 998_593, 962_658, 1260, "0.145117068", 1_000_000, 995_522, 625),
            (GLM, 965_326, 56_769, 968_590, 935_361, 79, "7.4851", 970_000, 967_614, 650),
        )
        for binding, tokens, embedded, proxy, observed, out, fee, cap, candidate, bps in cases:
            with self.subTest(model=binding.model):
                measured = dict(reading(tokens, embedded, 4000), request_shape=DENSE_ASCII)
                legacy = reservation(binding, proxy, 4000, audit.phase_b_reservation_rates)
                result = compare(binding, measured, legacy, audit.phase_b_reservation_rates,
                                 usage=api.Usage(observed, out, 0, None), actual_fee=Decimal(fee))
                self.assertGreater(result["baseline_shadow"]["input_tokens"], cap)
                self.assertEqual(result["shadow"]["input_tokens"], candidate)
                self.assertLess(result["shadow"]["input_tokens"], cap)
                self.assertEqual(result["shadow_margin_bps"], bps)
                self.assertEqual(result["observed"]["input_overrun"], 0)
                self.assertEqual(Decimal(result["observed"]["fee_overrun"]), 0)

    def test_lower_margin_only_matches_the_calibrated_shape_on_the_bound_model(self):
        text = "a" * (140 * 1024)
        user = {"role": "user", "content": [{"type": "text", "text": text}]}
        measured = reading(140_000, 8000)
        closed = {"messages": [user], "tool_choice": {"type": "none"},
                  "thinking": {"type": "enabled"}}
        self.assertEqual(request_shape(FLASH, api.wire(closed), measured), DENSE_ASCII)
        self.assertEqual(request_shape(GLM, api.wire(closed), measured), GENERAL)
        glm = dict(closed, thinking={"type": "disabled"})
        self.assertEqual(request_shape(GLM, api.wire(glm), measured), DENSE_ASCII)
        self.assertEqual(request_shape(SOL, api.wire(closed), measured), GENERAL)
        mixed_text = {"role": "user", "content": [{"type": "text", "text": text + "证据"}]}
        native_result = {"role": "user", "content": user["content"] + [{"type": "tool_result"}]}
        styled_text = {"role": "user", "content": [{"type": "text", "text": text, "cache_control": {}}]}
        for request in (
            dict(closed, tool_choice={"type": "auto"}),
            dict(closed, messages=[user, {"role": "assistant"}]),
            dict(closed, messages=[native_result]),
            dict(closed, messages=[mixed_text]),
            dict(closed, messages=[styled_text]),
            dict(closed, messages=[{"role": "user", "content": [{"type": "text", "text": "short"}]}]),
        ):
            with self.subTest(shape=tuple(request)):
                self.assertEqual(request_shape(FLASH, api.wire(request), measured), GENERAL)
        self.assertEqual(request_shape(FLASH, api.wire(closed), reading(45_000, 1000)), GENERAL)

    def test_tier_uses_shadow_upper_bound_and_only_one_uncertainty_allowance(self):
        old = reservation(SOL, 270_000, 64)
        result = compare(SOL, reading(265_000, 15_000), old, metered_c2.rate_bound)
        self.assertEqual(result["shadow"]["input_tokens"], 275_000)
        self.assertEqual(Decimal(result["shadow"]["fee"]), Decimal("2.75096"))
        self.assertEqual(Decimal(old.fee), Decimal("1.35064"))

    def test_completed_receipt_exposes_shortfalls_and_preserves_unknown_cache_counts(self):
        old = reservation(SOL, 300_000, 100)
        result = compare(SOL, reading(255_000, 15_000, 100), old, metered_c2.rate_bound,
                         usage=api.Usage(273_000, 120, 0, None), actual_fee=Decimal("2.7318"))
        observed = result["observed"]
        self.assertEqual(observed["input_overrun"], 9_000)
        self.assertEqual(observed["output_overrun"], 20)
        self.assertGreater(Decimal(observed["fee_overrun"]), 0)
        self.assertEqual(observed["cache_read_tokens"], 0)
        self.assertIsNone(observed["cache_write_tokens"])

    def test_missing_usage_does_not_release_the_live_gate_reservation(self):
        gate = metered_c2.Gate(GLM, Decimal("12"), metered_c2.LIMITS)
        request = {"model": GLM.model, "stream": True, "messages": [],
                   "max_tokens": 64, "thinking": {"type": "disabled"}}
        body, held = gate.reserve(request, 200)
        with self.assertRaisesRegex(api.StopStage, "missing_total_usage"):
            gate.settle(None)
        result = compare(GLM, reading(200, 10), Reservation(*held), metered_c2.rate_bound)
        self.assertEqual(result["observed"]["status"], "unsettled")
        self.assertIsNone(result["observed"]["fee_overrun"])
        self.assertEqual(gate.pending, held)
        self.assertEqual(api.wire(request), body)
        with self.assertRaisesRegex(api.StopStage, "unknown_usage_reservation_held"):
            gate.reserve(request, 200)

    def test_estimate_and_tariff_mismatch_cannot_pass_shadow_verification(self):
        old = reservation(GLM, 5000, 64)
        for invalid in (reading(10, 11), reading(500, 15, 0)):
            with self.assertRaisesRegex(ValueError, "invalid_shadow_meter_estimate"):
                compare(GLM, invalid, old, metered_c2.rate_bound)
        with self.assertRaisesRegex(ValueError, "shadow_output_limit_mismatch"):
            compare(GLM, reading(500, 15, 65), old, metered_c2.rate_bound)
        with self.assertRaisesRegex(ValueError, "legacy_reservation_tariff_mismatch"):
            compare(GLM, reading(500, 15), Reservation(5000, 64, Decimal(0)), metered_c2.rate_bound)

    def test_rejects_a_changed_body_and_wrong_echoed_binding(self):
        with TemporaryDirectory() as temp:
            executable = Path(temp) / "meter"
            executable.write_bytes(b"fixed test image")
            meter = RustRequestMeter(executable, file_hash(executable))
            original = br'{"messages":[{"content":"\u4f60"}]}'
            altered = original.replace(br"\u4f60", "你".encode())
            with patch("shadow_meter.subprocess.run") as call:
                with self.assertRaisesRegex(ValueError, "final_request_digest_mismatch"):
                    meter.measure(GLM, altered, api.digest(original))
                call.assert_not_called()
                wrong = {"schema": 1, "model": GLM.model, "protocol": "messages",
                         "endpoint": "https://unexpected.example/anthropic",
                         "request_bytes": len(original), "request_sha256": api.digest(original)}
                call.return_value = subprocess.CompletedProcess([], 0, json.dumps(wrong).encode(), b"")
                with self.assertRaisesRegex(ValueError, "shadow_meter_wire_binding_mismatch"):
                    meter.measure(GLM, original, api.digest(original))
                self.assertEqual(call.call_args.kwargs["input"], original)
                self.assertEqual(call.call_args.kwargs["env"], {})
                executable.write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "shadow_meter_build_mismatch"):
                    meter.measure(GLM, original, api.digest(original))

    def test_duplicate_or_missing_proxy_settlement_is_rejected(self):
        row = {"step": "B1", "request_sha256": "a", "request_bytes": 10, "estimated_input": 5,
               "reserved_input": 4106, "reserved_output": 64, "reserved_fee": "0.001",
               "model": GLM.model, "currency": GLM.currency}
        start = dict(row, kind="attempt_started")
        finish = dict(row, kind="attempt_finished")
        audit.verify_journal([start, finish], row)
        for events in ([start], [start, finish, finish]):
            with self.assertRaisesRegex(ValueError, "archive_proxy_journal_mismatch"):
                audit.verify_journal(events, row)


if __name__ == "__main__":
    unittest.main()
