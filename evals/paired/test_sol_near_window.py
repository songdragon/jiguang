from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import phase_a as api
import sol_near_window as probe
from shared import write_json


class SolNearWindowTest(unittest.TestCase):
    def setUp(self):
        scratch = TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.bundle = Path(scratch.name)
        self.request = {
            "model": probe.SOL.model, "input": [{"role": "user", "content": "Synthetic fixture"}],
            "instructions": "Return only the requested result.",
            "tool_choice": "none", "tools": [{"type": "function", "name": "read_fixture"}],
            "reasoning": {"effort": "low"}, "truncation": "disabled",
            **probe.GENERATION_OPTIONS,
        }
        body = api.wire(self.request)
        count_body = api.wire(probe.project_count(self.request))
        self.generation = self.bundle / "generation.json"
        self.count_request = self.bundle / "count-request.json"
        self.generation.write_bytes(body)
        self.count_request.write_bytes(count_body)
        self.plan = {
            "generation_sha256": api.digest(body), "count_request_sha256": api.digest(count_body),
            "native_input_estimate": 905_000, "generation_reservation": probe.reserve(body, 905_000),
        }
        self.digest = self.seal(self.plan)
        self.receipt = {
            "request_sha256": self.plan["count_request_sha256"],
            "http_status": 200,
            "response": {"object": "response.input_tokens", "input_tokens": 890_000},
        }

    def seal(self, plan):
        digest = probe.manifest_digest(plan)
        write_json(self.bundle / "manifest.json", {"plan": plan, "sha256": digest})
        return digest

    def test_matching_count_checks_the_exact_generation_payload_and_held_cost(self):
        count = probe.project_count(self.request)
        self.assertEqual(count["input"], self.request["input"])
        self.assertEqual(count["instructions"], self.request["instructions"])
        self.assertEqual(count["tools"], self.request["tools"])
        self.assertEqual(count["reasoning"], self.request["reasoning"])
        self.assertEqual(count["truncation"], "disabled")
        self.assertNotIn("max_output_tokens", count)
        checked = probe.check_count(self.bundle, self.digest, self.receipt)
        self.assertEqual(checked["input_tokens"], 890_000)
        self.assertEqual(checked["generation_reservation"],
                         {"input_tokens": 905_000, "output_tokens": 4_000, "usd": "4.585"})

    def test_wrong_count_receipts_and_counts_beyond_reservation_stop(self):
        for value in [869_999, 905_001, 910_001, True, "890000"]:
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "count_outside"):
                receipt = dict(self.receipt, response=dict(self.receipt["response"], input_tokens=value))
                probe.check_count(self.bundle, self.digest, receipt)
        with self.assertRaisesRegex(ValueError, "different_input"):
            probe.check_count(self.bundle, self.digest, dict(self.receipt, request_sha256="another"))
        with self.assertRaisesRegex(ValueError, "invalid_count_receipt"):
            probe.check_count(self.bundle, self.digest, dict(self.receipt, response={}))
        with self.assertRaisesRegex(ValueError, "invalid_count_receipt"):
            probe.check_count(self.bundle, self.digest, dict(self.receipt, http_status=429))

    def test_changed_files_or_resealed_payload_cannot_use_the_original_digest(self):
        self.count_request.write_bytes(b"{}")
        with self.assertRaisesRegex(ValueError, "probe_request_changed"):
            probe.check_count(self.bundle, self.digest, self.receipt)
        self.seal(dict(self.plan, count_request_sha256=api.digest(b"{}")))
        with self.assertRaisesRegex(ValueError, "probe_bundle_digest_mismatch"):
            probe.check_count(self.bundle, self.digest, self.receipt)

    def test_hosted_tools_external_state_and_rate_changes_are_rejected(self):
        for changes in [{"tools": [{"type": "web_search"}]}, {"conversation": "remote"},
                        {"service_tier": "priority"}, {"tool_choice": "required"},
                        {"prompt_cache_options": {"ttl": "12h"}}, {"truncation": "auto"}]:
            with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, "outside_frozen_probe"):
                probe.project_count(dict(self.request, **changes))

    def test_native_estimate_and_wire_bytes_independently_enforce_input_cap(self):
        with self.assertRaisesRegex(ValueError, "reservation_below_target"):
            probe.reserve(b"{}", probe.TARGET_MIN - 1)
        with self.assertRaisesRegex(ValueError, "reservation_exceeds_cap"):
            probe.reserve(b"{}", probe.INPUT_CAP + 1)
        with self.assertRaisesRegex(ValueError, "reservation_exceeds_cap"):
            probe.reserve(b"x" * probe.INPUT_CAP, 890_000)


if __name__ == "__main__":
    unittest.main()
