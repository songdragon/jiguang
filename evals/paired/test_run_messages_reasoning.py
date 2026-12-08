import json
import unittest

import phase_a as api
from phase_c import ArmLimit
from replay_stage_c import decode, synthetic_sse
import run_messages_reasoning as probe


def prepared(**fields):
    body = {"model": "glm-5.4", "thinking": {"type": "enabled"}, "stream": True,
            "output_config": {"effort": "high"}, "max_tokens": 32_768}
    request = body | fields
    return {"body": request, "wire": json.dumps(request),
            "estimate": {"tokens": 920_000, "uncertainty_tokens": 90_000, "method": "rendered_input"}}


class ReasoningProbeTest(unittest.TestCase):
    def test_rejects_effort_drift_and_second_request(self):
        with self.assertRaisesRegex(api.StopStage, "reasoning_effort_changed"):
            probe.reserve(prepared(output_config={"effort": "low"}))
        payload = prepared()
        gate, wire, _ = probe.reserve(payload)
        self.assertEqual(wire, payload["wire"].encode())
        with self.assertRaisesRegex(api.StopStage, "unknown_usage_reservation_held"):
            gate.reserve(prepared()["body"], 920_000)
        gate.settle(api.Usage(500, 20, None, None))
        with self.assertRaisesRegex(ArmLimit, "per_request_or_attempt_cap"):
            gate.reserve(prepared()["body"], 920_000)

    def test_never_releases_reservation_without_terminal_usage(self):
        gate, _, held = probe.reserve(prepared())
        reply = api.Reply(raw_usage={"input_tokens": 100, "output_tokens": 3})
        result = probe.evaluate(gate, reply, 200)
        self.assertEqual(result["reason"], "missing_total_usage")
        self.assertEqual(gate.pending, held)

    def test_thinking_and_exact_final_answer_are_independently_required(self):
        thinking = {"type": "thinking", "thinking": "simulated"}
        answer = {"type": "text", "text": json.dumps(probe.EXPECTED)}
        for blocks, reason in [
            ([thinking, answer], None),
            ([thinking], "final_answer_or_stop_mismatch"),
            ([answer], "thinking_output_not_observed"),
        ]:
            with self.subTest(reason=reason):
                gate, _, _ = probe.reserve(prepared())
                result = probe.evaluate(gate, decode(probe.BINDING, synthetic_sse(blocks)), 200)
                self.assertEqual(result["reason"], reason)
                self.assertIsNone(gate.pending)

    def test_enforces_the_single_request_input_cap(self):
        payload = prepared()
        payload["estimate"]["tokens"] = probe.LIMITS["input"] + 1
        with self.assertRaisesRegex(ArmLimit, "directional_token_cap"):
            probe.reserve(payload)

    def test_flash_uses_its_binding_and_tariff(self):
        flash = probe.BINDINGS["deepseek-flash"]
        with self.assertRaisesRegex(api.StopStage, "binding_or_thinking_changed"):
            probe.reserve(prepared(), flash)
        gate, _, held = probe.reserve(prepared(model=flash.model), flash)
        self.assertEqual(held[2], api.D("0.3153216"))
        blocks = [{"type": "thinking", "thinking": "simulated"},
                  {"type": "text", "text": json.dumps(probe.EXPECTED)}]
        reply = decode(flash, synthetic_sse(blocks, binding=flash))
        off_peak = tuple(rate / 2 for rate in flash.tariff)
        result = probe.evaluate(gate, reply, 200, off_peak)
        self.assertTrue(result["passed"])
        self.assertEqual(result["fee_usd"], "0.000087")
