import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from phase_a import BINDINGS, digest
import report_h4 as report
from shared import write_json


def audited(**overrides):
    return dict({
        "stage_stop": None, "trace": "matched", "outcome": "completed",
        "independent_status": "passed", "final_changed_behavior_pass": {"seq": 7},
        "shadow_completion": "would_allow",
    }, **overrides)


def attempt(number=1, **overrides):
    return dict({
        "attempt": number, "state": "settled", "request_sha256": "a" * 64, "request_bytes": 50,
        "request_body_verified": True, "input_tokens": 100, "output_tokens": 4,
        "cache_read_tokens": 0, "cache_write_tokens": None,
        "settled_fee_upper_bound": "0.20", "held_reservation": None,
    }, **overrides)


class H4ReportTest(unittest.TestCase):
    def test_separates_stops_disproved_completion_and_delivery(self):
        examples = [
            ({}, "verified_delivery"),
            ({"independent_status": "failed"}, "false_completion"),
            ({"independent_status": "failed", "outcome": "blocked"}, "ended_without_accepted_patch"),
            ({"independent_status": "unconfirmed"}, "judge_unconfirmed"),
            ({"outcome": "blocked"}, "accepted_patch_run_incomplete"),
            ({"final_changed_behavior_pass": None}, "accepted_patch_missing_delivery_evidence"),
            ({"shadow_completion": "would_reject"}, "accepted_patch_missing_delivery_evidence"),
            ({"outcome": "budget_exhausted"}, "runtime_budget_exhausted"),
            ({"stage_stop": "currency_cap", "independent_status": "failed"}, "evaluation_budget_stop"),
            ({"stage_stop": "missing_total_usage"}, "usage_unsettled"),
            ({"stage_stop": "reported_usage_exceeded_reservation"}, "reported_usage_exceeded_reservation"),
            ({"trace": "incomplete", "outcome": None}, "run_evidence_incomplete"),
        ]
        for overrides, expected in examples:
            with self.subTest(overrides=overrides):
                self.assertEqual(report.delivery_status(audited(**overrides)), expected)

    def test_usage_preserves_unknown_cache_and_pending_reservation(self):
        second = attempt(2, cache_read_tokens=None, cache_write_tokens=10)
        third = {"state": "finished_unsettled", "held_reservation": "1.85",
                 "result": "missing_total_usage"}
        totals = report.journal_totals([attempt(), second, third], True)
        self.assertEqual(totals["tokens"], {
            "input_tokens": 200, "output_tokens": 8,
            "cache_read_tokens": None, "cache_write_tokens": None,
        })
        self.assertEqual(totals["settled_attempts"], 2)
        self.assertEqual(totals["settled_fee_upper_bound"], "0.40")
        self.assertEqual(totals["recorded_held_reservation"], "1.85")
        self.assertEqual(totals["last_attempt_result"], "missing_total_usage")
        self.assertTrue(totals["incomplete_trailing_record"])

    def test_numbered_report_compares_forwarded_text_blocks_even_within_a_user_message(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            model = "deepseek-flash"
            attempts = []
            for number, state in [(1, "red"), (2, "green")]:
                body = {"model": model, "tool_choice": {"type": state}, "messages": [{
                    "role": "user", "content": [{"type": "text", "text": "stable contract"},
                                                {"type": "text", "text": state}],
                }]}
                raw = json.dumps(body).encode()
                (root / f"request-{number:02d}.json").write_bytes(raw)
                attempts.append(attempt(number, request_sha256=digest(raw),
                                        cache_read_tokens=0 if number == 1 else None))
            report_data = report.turn_report(root, model, attempts)
            first, second = report_data["attempts"]
            self.assertIsNone(first["forwarded_prefix"])
            self.assertEqual(second["forwarded_prefix"], {
                "changed_framing_fields": ["tool_choice"], "matching_input_blocks": 1,
            })
            self.assertEqual(first["cache_read_tokens"], 0)
            self.assertIsNone(second["cache_read_tokens"])
            self.assertIsNone(second["runtime"])
            self.assertNotIn("stable contract", json.dumps(report_data))
            (root / "request-02.json").write_bytes(b"replaced")
            with self.assertRaisesRegex(ValueError, "changed during the report"):
                report.turn_report(root, model, attempts)

    def test_confirmed_turns_compare_usage_and_cache_against_the_durable_ledger(self):
        checkpoint = {"reason": "provider_context_limit", "through_exchange": 2, "native_history_start": 3}
        events = [
            {"kind": "run_started", "run": {"budget": {
                "model_policy": {"window": {"context_tokens": 1000}}, "task_tokens": 2200,
            }}},
            {"kind": "context_checkpointed", "checkpoint": checkpoint},
            {"kind": "model_started", "seq": 4, "attempt": 1, "input_bytes": 30,
             "token_reservation": {"input": {"tokens": 60}, "output_tokens": 10}},
            {"kind": "model_finished", "seq": 6, "usage": {"input_tokens": 100, "output_tokens": 4},
             "cache_usage": {"read_tokens": 0, "written_tokens": None}},
        ]
        with patch.object(report, "durable_events", return_value=events):
            result = report.runtime_turns(Path("."), [attempt()], complete=True)
            self.assertEqual(result["window"], {"context_tokens": 1000})
            self.assertEqual(result["task_token_cap"], 2200)
            self.assertEqual(result["turns"][0]["checkpoint"], checkpoint)
            self.assertEqual(result["turns"][0]["candidate_input_bytes"], 30)
            with self.assertRaisesRegex(ValueError, "Provider usage does not match"):
                report.runtime_turns(Path("."), [attempt(input_tokens=102)], complete=True)
            with self.assertRaisesRegex(ValueError, "Provider cache usage does not match"):
                report.runtime_turns(Path("."), [attempt(cache_read_tokens=None)], complete=True)
            with self.assertRaisesRegex(ValueError, "durable model turn count"):
                report.runtime_turns(Path("."), [], complete=True)

    def test_partial_runtime_keeps_a_model_start_without_a_provider_attempt(self):
        events = [
            {"kind": "run_started", "run": {"budget": {"task_tokens": 300}}},
            {"kind": "model_started", "seq": 2, "attempt": 1, "input_bytes": 10},
        ]
        with patch.object(report, "durable_events", return_value=events):
            result = report.turn_report(Path("."), "gpt-6.2-sol", [], trace_matched=True)
        self.assertEqual(result["runtime_task_token_cap"], 300)
        self.assertEqual(result["attempts"], [])
        start, = result["runtime_starts_without_provider_record"]
        self.assertEqual(start["attempt"], 1)
        self.assertEqual(start["candidate_input_bytes"], 10)

    def test_settled_summary_must_agree_with_each_request(self):
        request = attempt()
        receipt = dict(request, fee_usd="0.20")
        row = {"stage_stop": None, "requests": 1, "request_receipts": [receipt],
               "input_tokens": 100, "output_tokens": 4, "settled_fee_upper_bound": "0.20", "held_fee": None}
        totals = report.journal_totals([request], False)
        self.assertTrue(report.confirm_settlement(row, [request], False, totals, "USD"))
        for overrides in ({"cache_read_tokens": None}, {"request_sha256": "b" * 64}):
            changed = dict(row, request_receipts=[dict(receipt, **overrides)])
            with self.assertRaisesRegex(ValueError, "disagrees with the provider journal"):
                report.confirm_settlement(changed, [request], False, totals, "USD")
        with self.assertRaisesRegex(ValueError, "incomplete request or journal"):
            report.confirm_settlement(row, [request], True, totals, "USD")
        stopped = dict(row, stage_stop="missing_total_usage")
        self.assertFalse(report.confirm_settlement(stopped, [], True, totals, "USD"))

    def test_judge_classification_is_bound_to_the_independent_file(self):
        with TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            judge = root / "independent" / "g01"
            judge.mkdir(parents=True)
            write_json(judge / "result.json", {"passed": False, "behavior": "failed"})
            forged = {"independent": {"passed": True, "behavior": "passed"},
                      "independent_directory": "independent/g01"}
            with self.assertRaisesRegex(ValueError, "disagrees with the independent judge"):
                report.confirm_grade(root, forged)

    def test_paired_deltas_require_delivery_measurement_and_same_resolved_model(self):
        base = {"model": "gpt-6.2-sol", "arm": "minimal", "currency": "USD",
                "status": "verified_delivery", "measurement_complete": True,
                "resolved_model": "sol-version",
                "provider_journal": report.journal_totals([attempt(), attempt(2)], False)}
        trial = dict(base, arm="jiguang", provider_journal=report.journal_totals([attempt()], False))
        delta = report.pair_result(trial, base)["paired_delivery_deltas"]
        self.assertEqual((delta["requests"], delta["input_tokens"], delta["fee_upper_bound"]), (-1, -100, "-0.20"))
        self.assertEqual(delta["cache_read_tokens"], 0)
        self.assertIsNone(delta["cache_write_tokens"])
        for overrides in ({"status": "false_completion"}, {"measurement_complete": False},
                          {"resolved_model": "other-version"}):
            result = report.pair_result(base, dict(trial, **overrides))
            self.assertIsNone(result["paired_delivery_deltas"])
            self.assertTrue(result["comparison_gap"])

    def test_open_reservation_is_visible_without_a_summary_or_candidate_result(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            models = [{"model": item.model, "currency": item.currency, "arm_order": ["minimal", "jiguang"]}
                      for item in BINDINGS]
            plan = {"case": "H4", "offline_only": False, "models": models}
            sha = digest(report.canonical(plan))
            write_json(root / "manifest.json", {"plan": plan, "sha256": sha})
            arm = root / models[0]["model"] / "minimal"
            arm.mkdir(parents=True)
            packet = b'{"model":"fixture"}'
            (arm / "request-01.json").write_bytes(packet)
            log = {"kind": "attempt_started", "attempt": 1, "request_sha256": digest(packet),
                   "request_bytes": len(packet), "reserved_input": 100, "reserved_output": 20,
                   "reserved_usd": "1.85"}
            (arm / "provider-journal.jsonl").write_text(json.dumps(log) + "\n")
            result = report.report_directory(root, sha)
            self.assertEqual(result["summary_state"], "missing")
            observed, no_record = result["arms"][:2]
            self.assertEqual(observed["status"], "journal_only")
            self.assertEqual(observed["provider_journal"]["last_attempt_state"], "reservation_only")
            self.assertEqual(no_record["status"], "no_recorded_attempts")
            self.assertEqual(observed["provider_journal"]["recorded_held_reservation"], "1.85")
            self.assertIsNone(observed["provider_journal"]["tokens"]["input_tokens"])
            self.assertFalse((root / "summary.json").exists())
            (root / "summary.json").write_text('{"runs":')
            truncated = report.report_directory(root, sha)
            self.assertEqual(truncated["summary_state"], "unreadable")
            self.assertEqual(truncated["arms"], result["arms"])
            with self.assertRaisesRegex(ValueError, "sealed H4 manifest"):
                report.report_directory(root, "wrong")


if __name__ == "__main__":
    unittest.main()
