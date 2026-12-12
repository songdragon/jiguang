from concurrent.futures import ThreadPoolExecutor
from decimal import Decimal
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
import threading
import unittest

import phase_a as api
import run_sol_near_window as runner
from shared import read_json, write_json
import sol_near_window as probe


class RunSolNearWindowTest(unittest.TestCase):
    def setUp(self):
        scratch = TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.bundle = self.root / "bundle"
        self.bundle.mkdir()
        self.registry = self.root / "registry"
        request = {"model": probe.SOL.model, "input": "Synthetic fixture",
                   "truncation": "disabled", **probe.GENERATION_OPTIONS}
        self.body = api.wire(request)
        self.count_body = api.wire(probe.project_count(request))
        self.answer = {"region": "synthetic", "factor": 3, "adjustment": 1, "result": 7}
        self.plan = {"generation_sha256": api.digest(self.body),
                     "count_request_sha256": api.digest(self.count_body),
                     "native_input_estimate": 904_850,
                     "generation_reservation": probe.reserve(self.body, 904_850),
                     "expected_answer": self.answer}
        self.digest = probe.manifest_digest(self.plan)
        write_json(self.bundle / "manifest.json", {"plan": self.plan, "sha256": self.digest})
        (self.bundle / "generation.json").write_bytes(self.body)
        (self.bundle / "count-request.json").write_bytes(self.count_body)
        self.run_state = self.registry / self.plan["generation_sha256"]
        self.cap = Decimal("4.58425")

    def counter(self, data, timeout, *, count=890_000):
        self.assertEqual(timeout, 90)
        self.assertEqual(data, self.count_body)
        intent = read_json(self.run_state / "count" / "intent.json")
        self.assertEqual(intent["request_sha256"], api.digest(data))
        self.assertIsNone(intent["generation_reservation"])
        return {"http_status": 200, "response": {"object": "response.input_tokens",
                                                  "input_tokens": count}}

    def count(self, transport=None):
        return runner.run_count(self.bundle, self.digest, self.registry, transport or self.counter)

    def reply(self, *, input_tokens=890_000, output_tokens=40, answer=None):
        return api.Reply(
            terminal=True, model=probe.SOL.model, stop="completed",
            raw_usage={"input_tokens": input_tokens, "output_tokens": output_tokens,
                       "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 0}},
            output=[{"type": "message", "content": [{"type": "output_text", "text":
                     json.dumps(self.answer if answer is None else answer)}]}],
        )

    def generator(self, binding, data, path, timeout):
        self.assertEqual(binding, probe.SOL)
        self.assertEqual(data, self.body)
        self.assertEqual(timeout, 600)
        intent = read_json(path.parent / "intent.json")
        self.assertEqual(intent["request_sha256"], api.digest(data))
        self.assertEqual(intent["generation_reservation"]["usd"], "4.58425")
        path.write_bytes(b"simulated fixture stream")
        return self.reply(), 200, 0.1

    def generate(self, transport=None, *, cap=None, bundle=None):
        return runner.run_generation(bundle or self.bundle, self.digest, self.registry,
                                     self.cap if cap is None else cap, transport or self.generator)

    def test_exact_body_is_sent_once_and_complete_evidence_settles_spend(self):
        self.assertEqual(self.count()["outcome"], "eligible")
        result = self.generate()
        self.assertEqual(result["outcome"], "passed")
        self.assertEqual(result["input_tokens"], 890_000)
        self.assertEqual(result["output_tokens"], 40)
        self.assertEqual(result["settled_usd"], "3.5606")
        self.assertIsNone(result["held_usd"])
        self.assertEqual(result, read_json(self.run_state / "generation" / "result.json"))
        copied = self.root / "bundle-copy"
        shutil.copytree(self.bundle, copied)
        with self.assertRaisesRegex(ValueError, "generation_already_claimed"):
            self.generate(bundle=copied)
        with self.assertRaisesRegex(ValueError, "count_already_claimed"):
            self.count()

    def test_missing_count_or_insufficient_approval_never_claims_generation(self):
        with self.assertRaisesRegex(ValueError, "eligible_count_receipt_required"):
            self.generate()
        self.count()
        with self.assertRaisesRegex(ValueError, "approved_fee_below_reservation"):
            self.generate(cap=Decimal("4.58"))
        self.assertFalse((self.run_state / "generation").exists())

    def test_out_of_range_count_is_terminal_for_this_probe(self):
        result = self.count(lambda data, timeout: self.counter(data, timeout, count=866_000))
        self.assertEqual(result["reason"], "count_outside_metered_near_window_target")
        with self.assertRaisesRegex(ValueError, "eligible_count_receipt_required"):
            self.generate()
        with self.assertRaisesRegex(ValueError, "count_already_claimed"):
            self.count()

    def test_missing_generation_usage_keeps_full_reservation(self):
        self.count()
        result = self.generate(lambda *_: (api.Reply(error="TimeoutError"), None, 0.1))
        self.assertEqual(result["reason"], "missing_total_usage")
        self.assertEqual(result["held_usd"], "4.58425")
        self.assertNotIn("settled_usd", result)
        with self.assertRaisesRegex(ValueError, "generation_already_claimed"):
            self.generate()

    def test_overrun_wrong_count_and_wrong_answer_remain_failures_with_receipts(self):
        outcomes = [
            (self.reply(output_tokens=4_001), "reported_usage_exceeded_reservation"),
            (self.reply(input_tokens=890_001), "count_and_generation_input_differ"),
            (self.reply(answer={"result": 99}), "evidence_incorrect"),
        ]
        tool_reply = self.reply()
        tool_reply.output.append({"type": "web_search_call"})
        outcomes.append((tool_reply, "unexpected_tool_in_window_probe"))
        for reply, reason in outcomes:
            with self.subTest(reason=reason):
                result = runner.settle(self.plan, 890_000, reply, 200)
                self.assertEqual(result["outcome"], "stopped")
                self.assertEqual(result["reason"], reason)
                self.assertIsNone(result["held_usd"])
                self.assertIn("settled_usd", result)

    def test_interruption_after_generation_intent_prevents_redispatch(self):
        self.count()

        def interrupted(*_):
            raise KeyboardInterrupt

        with self.assertRaises(KeyboardInterrupt):
            self.generate(interrupted)
        attempt = self.run_state / "generation"
        self.assertEqual(read_json(attempt / "intent.json")["generation_reservation"]["usd"], "4.58425")
        self.assertFalse((attempt / "result.json").exists())
        with self.assertRaisesRegex(ValueError, "generation_already_claimed"):
            self.generate()

    def test_parallel_count_commands_dispatch_exactly_once(self):
        first_entered = threading.Event()
        second_finished = threading.Event()

        def slow_transport(data, timeout):
            first_entered.set()
            self.assertTrue(second_finished.wait(3))
            return self.counter(data, timeout)

        with ThreadPoolExecutor(max_workers=2) as pool:
            first = pool.submit(self.count, slow_transport)
            self.assertTrue(first_entered.wait(3))
            second = pool.submit(self.count)
            try:
                with self.assertRaisesRegex(ValueError, "count_already_claimed"):
                    second.result(timeout=3)
            finally:
                second_finished.set()
            self.assertEqual(first.result(timeout=3)["outcome"], "eligible")


if __name__ == "__main__":
    unittest.main()
