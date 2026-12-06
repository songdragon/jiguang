"""Offline tests for budget admission, receipt settlement and the exact Stage A plan."""
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import phase_a as a


def request_for(binding):
    limit = "max_output_tokens" if binding.responses else "max_tokens"
    return {"model": binding.model, limit: 2_000, "stream": True}


class BudgetTest(unittest.TestCase):
    def gate(self, binding=a.BINDINGS[0], pool=None):
        return a.Gate(binding, pool or {"USD": a.D(0), "CNY": a.D(0)})

    def test_oversized_input_is_rejected_before_any_attempt(self):
        gate = self.gate()
        with self.assertRaisesRegex(a.StopStage, "per_request_token_cap"):
            gate.admit("A1", request_for(gate.binding), 75_001)
        self.assertEqual(gate.attempts, 0)
        self.assertEqual(gate.pool["USD"], 0)

    def test_oversized_output_is_rejected_before_any_attempt(self):
        gate = self.gate()
        body = request_for(gate.binding)
        body["max_output_tokens"] = 2_001
        with self.assertRaisesRegex(a.StopStage, "per_request_token_cap"):
            gate.admit("A1", body, 25_000)
        self.assertEqual(gate.attempts, 0)

    def test_spending_cap_is_checked_before_attempt_across_model_group(self):
        gate = self.gate(a.BINDINGS[1], {"USD": a.D("1.14999"), "CNY": a.D(0)})
        with self.assertRaisesRegex(a.StopStage, "currency_cap"):
            gate.admit("A1", request_for(gate.binding), 65_000)
        self.assertEqual(gate.attempts, 0)

    def test_model_spending_cap_is_checked_before_attempt(self):
        gate = self.gate()
        gate.cost = a.D(".995")
        with self.assertRaisesRegex(a.StopStage, "currency_cap"):
            gate.admit("A1", request_for(gate.binding), 65_000)
        self.assertEqual(gate.attempts, 0)

    def test_model_input_and_output_totals_are_reserved_separately(self):
        for inp, out in [(299_000, 0), (0, 7_999)]:
            gate = self.gate()
            gate.input, gate.output = inp, out
            with self.assertRaisesRegex(a.StopStage, "model_token_cap"):
                gate.admit("A1", request_for(gate.binding), 65_000)
            self.assertEqual(gate.attempts, 0)

    def test_missing_receipt_holds_entire_reservation_and_prevents_next_request(self):
        gate = self.gate()
        _, _, reserved = gate.admit("A1", request_for(gate.binding), 65_000)
        with self.assertRaisesRegex(a.StopStage, "missing_total_usage"):
            gate.settle(None, gate.binding.tariff)
        with self.assertRaisesRegex(a.StopStage, "unknown_usage_reservation"):
            gate.admit("A2", request_for(gate.binding), 65_000)
        self.assertEqual(gate.attempts, 1)
        self.assertEqual(gate.pool["USD"], reserved)

    def test_paid_usage_above_reservation_is_recorded_and_flagged(self):
        gate = self.gate()
        gate.admit("A1", request_for(gate.binding), 65_000)
        amount, _, stop = gate.settle(a.Usage(65_001, 2, 0, 0), gate.binding.tariff)
        self.assertEqual(stop, "reported_usage_exceeded_reservation")
        self.assertEqual(gate.cost, amount)
        self.assertEqual(gate.input, 65_001)

    def test_only_four_ordinal_attempts_allowed_and_cached_counts_are_charged_once(self):
        gate = self.gate()
        for step in a.STEPS:
            gate.admit(step, request_for(gate.binding), 65_000)
            amount, source, stop = gate.settle(a.Usage(60_000, 10, 55_000, 4_000), gate.binding.tariff)
            self.assertEqual(amount, a.D(".0176"))
            self.assertEqual(source, "tariff_calculated")
            self.assertIsNone(stop)
        with self.assertRaisesRegex(a.StopStage, "unplanned_or_duplicate"):
            gate.admit("A4", request_for(gate.binding), 65_000)
        self.assertEqual(gate.attempts, 4)

    def test_missing_cache_fields_are_distinct_from_missing_complete_usage(self):
        gpt, deepseek, glm = a.BINDINGS
        receipt = {"input_tokens": 60_010, "output_tokens": 30}
        self.assertIsNone(a.usage_from(deepseek, receipt))
        self.assertIsNone(a.usage_from(gpt, {"input_tokens": 60_000}))
        self.assertEqual(a.usage_from(glm, receipt).read, None)
        self.assertEqual(a.usage_from(gpt, receipt).cost(gpt.tariff)[1], "tariff_upper_bound")
        mixed = {"input_tokens": 1000, "output_tokens": 30, "cache_read_input_tokens": 59_000}
        self.assertEqual(a.usage_from(deepseek, mixed).input, 60_000)
        self.assertEqual(a.usage_from(glm, dict(mixed, total_tokens=60_030)).input, 60_000)
        inclusive = dict(mixed, input_tokens=60_000, total_tokens=60_030)
        self.assertEqual(a.usage_from(glm, inclusive).input, 60_000)

    def test_messages_receipt_prefers_final_usage_and_requires_final_output(self):
        decoder = a.Decode(a.BINDINGS[1])
        decoder.event({"type": "message_start", "message": {"usage": {
            "input_tokens": 30, "output_tokens": 0, "cache_read_input_tokens": 10,
        }}}, 0)
        decoder.event({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {
            "input_tokens": 1_000, "cache_read_input_tokens": 59_000, "output_tokens": 12,
        }}, 0)
        decoder.event({"type": "message_stop"}, 0)
        self.assertEqual(a.usage_from(a.BINDINGS[1], decoder.reply.raw_usage), a.Usage(60_000, 12, 59_000, 0))
        decoder = a.Decode(a.BINDINGS[1])
        decoder.event({"type": "message_start", "message": {"usage": {
            "input_tokens": 1_000, "output_tokens": 0, "cache_read_input_tokens": 59_000,
        }}}, 0)
        decoder.event({"type": "message_stop"}, 0)
        self.assertIsNone(a.usage_from(a.BINDINGS[1], decoder.reply.raw_usage))


class CandidateEncoderTest(unittest.TestCase):
    binary = Path(os.environ["JG_PHASE_A_ENCODER"])

    def fake_reply(self, binding, step, unit, marker, stamp):
        hit = 57_000 if step in ("A2", "A3") else 0
        if binding.responses:
            usage = {"input_tokens": 60_000, "output_tokens": 50,
                     "input_tokens_details": {"cached_tokens": hit, "cache_write_tokens": 0}}
            call = {"type": "function_call", "call_id": "call_local", "name": "read_cache_fixture",
                    "arguments": json.dumps({"artifact": "cache-fixture"}), "status": "completed"}
            output = [{"type": "message", "content": [
                {"type": "output_text", "text": f"{stamp}:{unit}" if step == "A2" else marker}]}]
            return a.Reply(raw_usage=usage, model=binding.model,
                           output=[{"type": "reasoning", "encrypted_content": "opaque"}, call]
                           if step in ("A1", "A4") else output, terminal=True, stop="completed")
        usage = {"input_tokens": 60_000 - hit, "output_tokens": 50,
                 "cache_read_input_tokens": hit, "cache_creation_input_tokens": 0}
        tool = {"type": "tool_use", "id": "toolu_local", "name": "read_cache_fixture",
                "input": {"artifact": "cache-fixture"}}
        return a.Reply(raw_usage=usage, model=binding.model, terminal=True,
                       output=[{"type": "thinking", "thinking": "opaque", "signature": "signed"}, tool]
                       if step in ("A1", "A4") else [
                           {"type": "text", "text": f"{stamp}:{unit}" if step == "A2" else marker}],
                       stop="tool_use" if step in ("A1", "A4") else "end_turn")

    def test_all_three_candidate_encoders_preserve_prefix_pair_calls_and_respect_caps(self):
        seed = a.digest(b"offline stage a")
        for binding in a.BINDINGS:
            with self.subTest(binding=binding.model), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                _, _, unit, marker, stamp, _ = a.bases(self.binary, binding, seed)
                sent = []

                def fake(b, body, path, timeout):
                    self.assertEqual(b, binding)
                    self.assertLessEqual(timeout, a.MAX_SECONDS)
                    step = a.STEPS[len(sent)]
                    sent.append(json.loads(body))
                    path.write_bytes(b"simulated event")
                    return self.fake_reply(b, step, unit, marker, stamp), 200, .01

                with patch.object(a, "send", fake), patch.object(a.time, "sleep"):
                    result = a.run_binding(binding, root, self.binary, seed, {"USD": a.D(0), "CNY": a.D(0)})
                self.assertEqual(result["cache_result"], "confirmed")
                self.assertTrue(result["protocol_and_answers_passed"])
                self.assertEqual(result["requests_sent"], 4)
                self.assertGreaterEqual(result["requests"][1]["shared_prefix_blocks"], 4)
                self.assertIsNotNone(result["requests"][3]["first_changed_block"])
                native_output = sent[1]["input"] if binding.responses else sent[1]["messages"]
                self.assertIn(stamp, json.dumps(native_output))
                self.assertIn("call_local" if binding.responses else "toolu_local", json.dumps(native_output))

    def test_missing_usage_on_transport_never_issues_second_request(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(a, "send") as send:
            send.return_value = (a.Reply(error="http_503"), 503, .01)
            folder = Path(tmp)
            with self.assertRaisesRegex(a.StopStage, "missing_total_usage"):
                a.run_binding(a.BINDINGS[0], folder, self.binary, "f" * 64, {"USD": a.D(0), "CNY": a.D(0)})
            self.assertEqual(send.call_count, 1)
            log = [json.loads(line) for line in (folder / "journal.jsonl").read_text().splitlines()]
            self.assertEqual([row["kind"] for row in log], ["attempt_started", "attempt_finished"])
            result = json.loads((folder / "gpt-6.2-sol.summary.json").read_bytes())
            self.assertIsNotNone(result["unknown_reservation"])
