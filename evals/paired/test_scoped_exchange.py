"""Exercise the new scoped delivery and metering through native recorded bytes."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory
import time
import unittest

import metered_c2 as meter
import phase_a as api
from offline_c2_wire import recorded_reply
from replay_full_holdout_pair import FullHoldoutArm
from replay_stage_c import reply_for_sse
from scoped_exchange import ScopedGate
from test_metered_c2 import packet


SOURCE = "crates/jiguang-core/src/approved.rs"
OUTSIDE = "crates/jiguang-core/src/other.rs"


def block(name, arguments):
    return {"type": "tool_use", "name": name, "input": arguments, "id": name}


def arm(root, binding, calls, *, scoped=True, fault=None):
    def transport(_binding, _body, path, _remaining):
        usage = {"input_tokens": 6000 if fault == "overrun" else 100, "output_tokens": 64}
        raw = recorded_reply(binding, calls, 1, usage, False)
        reply, code, seconds = reply_for_sse(binding, path, raw)
        if fault == "interrupted":
            reply.terminal = False
        if fault == "different_saved_receipt":
            path.write_bytes(recorded_reply(binding, calls, 1, dict(usage, input_tokens=101), False))
        return reply, code, seconds

    gate = meter.Gate(binding, api.D("10"), meter.LIMITS)
    return FullHoldoutArm("H2", "test", Path(root), meter.LIMITS, gate, time.monotonic() + 10,
                          transport=transport, binding=binding, allowed_paths=frozenset({SOURCE}),
                          resolved_scope=scoped)


class ScopedExchangeTest(unittest.TestCase):
    def test_only_scoped_flash_can_apply_the_adapters_focused_thinking_mode(self):
        binding = api.BINDINGS[1]
        request = json.loads(packet(binding)["request"])
        request["thinking"] = {"type": "disabled"}
        request["tools"] = [{"name": "edit_line_ranges"}]
        gate = meter.Gate(binding, api.D("10"), meter.LIMITS)
        with self.assertRaisesRegex(api.StopStage, "thinking_changed"):
            gate.reserve(request, 5000)
        scoped = ScopedGate(binding, api.D("10"), meter.LIMITS)
        body, (inp, out, hold) = scoped.reserve(request, 5000)
        self.assertEqual(json.loads(body)["thinking"]["type"], "disabled")
        self.assertEqual(hold, (meter.rate_bound(binding, inp)[0] * inp
                               + meter.rate_bound(binding, inp)[3] * out) / api.D(1_000_000))
        for name in ("search", "request_input", "run_command"):
            check = ScopedGate(binding, api.D("10"), meter.LIMITS)
            with self.subTest(tool=name), self.assertRaisesRegex(api.StopStage, "thinking_changed"):
                check.reserve(dict(request, tools=[{"name": name}]), 5000)

    def test_native_range_requires_scoped_driver_and_checks_addressable_siblings(self):
        for binding in api.BINDINGS:
            key = "sse" if binding.responses else "messages_sse"
            for name in ("edit_lines", "edit_line_ranges"):
                change = block(name, {"version_id": 1})
                for scoped, calls, deliver in (
                    (True, [change], True),
                    (False, [change], False),
                    (True, [change, block("write_file", {"path": OUTSIDE})], False),
                    (True, [change, block("run_command", {"argv": ["pwd"]})], False),
                ):
                    with self.subTest(model=binding.model, tool=name, scoped=scoped, deliver=deliver), TemporaryDirectory() as root:
                        active = arm(root, binding, calls, scoped=scoped)
                        result = active.exchange(packet(binding))
                        self.assertEqual(result[key] is not None, deliver)
                        self.assertEqual(result["error"] is None, deliver)
                        self.assertIsNone(active.gate.pending)
                        self.assertEqual(active.gate.input, 100)

    def test_bad_receipts_stop_before_native_delivery_and_keep_accounting(self):
        for binding in api.BINDINGS:
            for fault, reason, held in (
                ("interrupted", "missing_total_usage", True),
                ("overrun", "reported_usage_exceeded_reservation", False),
                ("different_saved_receipt", "native_receipt_mismatch", False),
            ):
                with self.subTest(model=binding.model, fault=fault), TemporaryDirectory() as root:
                    active = arm(root, binding, [], fault=fault)
                    with self.assertRaisesRegex(api.StopStage, reason):
                        active.exchange(packet(binding))
                    self.assertEqual(active.stop, reason)
                    self.assertEqual(active.gate.pending is not None, held)
                    self.assertEqual(active.gate.attempts, 1)
                    rows = [json.loads(line) for line in
                            (Path(root) / "provider-journal.jsonl").read_text().splitlines()]
                    self.assertEqual([row["kind"] for row in rows], ["attempt_started", "attempt_finished"])
                    self.assertEqual(rows[-1]["result"], reason)


if __name__ == "__main__":
    unittest.main()
