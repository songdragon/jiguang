"""Verify frozen-plan and request guards without provider access."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import time
import unittest
from unittest.mock import patch

import metered_c2 as meter
import phase_a as api
import phase_c as phase
from offline_c2_wire import recorded_reply
from replay_stage_c import reply_for_sse

SOL, FLASH, GLM = api.BINDINGS
D = api.D


def request(binding, out=4_096):
    body = dict(model=binding.model, stream=True, tools=[])
    if binding.responses:
        return dict(body, max_output_tokens=out)
    return dict(body, max_tokens=out, thinking={"type": "enabled" if binding == FLASH else "disabled"})


def packet(binding, estimate=5_000):
    return {"request": json.dumps(request(binding)), "estimated_input": estimate}


class MeterTest(unittest.TestCase):
    def test_standard_rate_reservation_covers_long_sol_and_forces_standard(self):
        gate = meter.Gate(SOL, D("10"), meter.LIMITS)
        payload, (inp, out, hold) = gate.reserve(request(SOL), 272_001)
        self.assertEqual(json.loads(payload)["service_tier"], "default")
        self.assertIs(json.loads(payload)["store"], False)
        self.assertEqual(hold, (10*inp + 15*out)/D(1_000_000))
        amount, source, exceeds = gate.settle(api.Usage(270_000, 64, 0, 0))
        self.assertEqual(amount, D("0.54064"))
        self.assertEqual(source, "public_tariff_upper_bound")
        self.assertFalse(exceeds)
        self.assertIsNone(gate.pending)

    def test_scope_and_caps_stop_before_any_transport(self):
        for binding, body, estimate, fee, reason in (
            (SOL, dict(request(SOL), service_tier="fast"), 5_000, "5", "service_tier"),
            (SOL, dict(request(SOL), store=True), 5_000, "5", "provider_history"),
            (SOL, dict(request(SOL), tools=[{"type": "web_search"}]), 5_000, "5", "hosted_tool"),
            (FLASH, dict(request(FLASH), thinking={"type": "disabled"}), 5_000, "5", "thinking"),
            (GLM, dict(request(GLM), model=FLASH.model), 5_000, "5", "binding"),
            (SOL, request(SOL), 1_090_000, "10", "directional_token"),
            (GLM, request(GLM, 32_769), 5_000, "5", "per_request"),
            (GLM, request(GLM), 5_000, "0.01", "currency_cap"),
        ):
            with self.subTest(reason=reason):
                gate = meter.Gate(binding, D(fee), meter.LIMITS)
                with self.assertRaisesRegex(api.StopStage, reason):
                    gate.reserve(body, estimate)
                self.assertEqual(gate.attempts, 0)
                self.assertIsNone(gate.pending)

    def test_missing_and_overrun_usage_never_reach_rust(self):
        for binding in api.BINDINGS:
            for fault in ("interrupted", "unknown_total", "overage", "model_changed"):
                with self.subTest(model=binding.model, fault=fault), TemporaryDirectory() as temp:
                    attempts = []

                    def provider(bound, payload, path, time_left):
                        self.assertEqual(bound, binding)
                        attempts.append(payload)
                        usage = {"input_tokens": 5_001 if fault=="overage" else 100,
                                 "output_tokens": 64}
                        if fault == "unknown_total":
                            usage["total_tokens"] = "unknown"
                        step = recorded_reply(bound, [], 1, usage, False)
                        reply, code, seconds = reply_for_sse(bound, path, step)
                        if fault == "interrupted":
                            reply.terminal = False
                        if fault == "model_changed":
                            reply.model = "unpriced_model"
                        return reply, code, seconds

                    root = Path(temp)
                    gate = meter.Gate(binding, D("10"), meter.LIMITS)
                    arm = phase.Arm("C2", binding.model, root, meter.LIMITS, gate,
                                    time.monotonic()+5, transport=provider, binding=binding)
                    reasons = {"interrupted": "missing_total_usage", "unknown_total": "missing_total_usage",
                               "overage": "reported_usage_exceeded_reservation",
                               "model_changed": "resolved_model_changed"}
                    with self.assertRaisesRegex(api.StopStage, reasons[fault]):
                        arm.exchange(packet(binding))
                    rows = [json.loads(line) for line in (root / "provider-journal.jsonl").read_text().splitlines()]
                    self.assertEqual([r["kind"] for r in rows], ["attempt_started", "attempt_finished"])
                    self.assertEqual(rows[-1]["result"], reasons[fault])
                    self.assertEqual(len(attempts), 1)
                    if fault == "overage":
                        self.assertIsNone(gate.pending)
                        self.assertEqual(gate.input, 5_001)
                    else:
                        self.assertEqual(gate.input, 0)
                        self.assertIsNotNone(gate.pending)
                        with self.assertRaisesRegex(api.StopStage, "unknown_usage"):
                            arm.exchange(packet(binding))
                        self.assertEqual(len(attempts), 1)

    def test_known_overage_terminates_the_model_series(self):
        with TemporaryDirectory() as temp, patch.object(meter, "run_arm") as arm:
            arm.return_value = {"model": SOL.model, "stage_stop": "reported_usage_exceeded_reservation"}
            caps = {binding.model: D("10") for binding in api.BINDINGS}
            report = meter.execute_series({}, None, Path(temp), caps, "fixture", None)
            self.assertEqual(report, 1)
            self.assertEqual(arm.call_count, 1)
            self.assertEqual(arm.call_args.args[3], SOL)

    def test_response_tool_paths_are_checked_before_rust_execution(self):
        for path, allowed in (("crates/jiguang-cli/src/main.rs", True), ("../main.rs", False)):
            with self.subTest(path=path), TemporaryDirectory() as temp:
                def provider(binding, _body, destination, _seconds):
                    block = {"type": "tool_use", "id": "c2", "name": "write_file", "input": {"path":path}}
                    frame = recorded_reply(binding, [block], 1, {"input_tokens": 100, "output_tokens":64}, False)
                    return reply_for_sse(binding, destination, frame)
                gate = meter.Gate(SOL, D("10"), meter.LIMITS)
                arm = phase.Arm("C2", SOL.model, Path(temp), meter.LIMITS, gate,
                                time.monotonic()+5, transport=provider, binding=SOL)
                result = arm.exchange(packet(SOL))
                self.assertEqual(result["error"] is None, allowed)
                self.assertEqual(result["sse"] is not None, allowed)
                self.assertEqual(gate.input, 100)

    def test_preflight_needs_both_paths_for_all_models_on_the_exact_driver(self):
        with TemporaryDirectory() as temp:
            path = Path(temp) / "offline.json"
            rows = []
            for binding in api.BINDINGS:
                for scenario in meter.SCENARIOS:
                    checks = {key: True for key in ("format", "clippy", "regression", "build")}
                    checks["hidden_behavior"] = {str(i): True for i in range(11)}
                    rows.append({"model": binding.model, "scenario": scenario, "outcome": "completed",
                                 "independent": {"passed": True, "checks": checks},
                                 "path_confirmed": True, "argument_recovery": True,
                                 "policies": [{"window": {"context_tokens": 1_000_000}}]})
            report = {"freeze_sha256": meter.FROZEN_SHA256, "driver_sha256": "fixture",
                      "remote_requests": 0, "metered_preflight": True, "runs": rows}
            api.save_json(path, report)
            self.assertEqual(len(meter.verify_preflight([path], "fixture")), 6)
            with self.assertRaisesRegex(ValueError, "exact driver"):
                meter.verify_preflight([path], "another")
            api.save_json(path, dict(report, metered_preflight=False))
            with self.assertRaisesRegex(ValueError, "metered offline"):
                meter.verify_preflight([path], "fixture")
            api.save_json(path, dict(report, runs=rows[:-1]))
            with self.assertRaisesRegex(ValueError, "each of the three"):
                meter.verify_preflight([path], "fixture")


if __name__ == "__main__":
    unittest.main()
