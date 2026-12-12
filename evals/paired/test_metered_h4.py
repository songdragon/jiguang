from io import StringIO
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import metered_h4 as live
from shared import file_hash, write_json


def live_manifest(root):
    plan = {"case": "H4", "offline_only": False, "models": [
        {"model": binding.model, "currency": binding.currency, "arm_order": ["minimal", "jiguang"]}
        for binding in live.api.BINDINGS
    ]}
    digest = live.api.digest(live.meter.canonical(plan))
    write_json(root / "manifest.json", {"plan": plan, "sha256": digest})


class MeteredH4Test(unittest.TestCase):
    def test_refuses_mismatched_approval_before_opening_preflight(self):
        with TemporaryDirectory() as directory:
            plan = Path(directory) / "plan.json"
            write_json(plan, {"plan": {}, "sha256": live.api.digest(live.meter.canonical({}))})
            with patch.object(live, "prepare_plan", side_effect=AssertionError("Unexpected file access")):
                with self.assertRaisesRegex(ValueError, "approved digest"):
                    live.check_plan(plan, "unapproved")

    def test_refuses_a_resealed_plan_if_reconstructed_inputs_do_not_match(self):
        with TemporaryDirectory() as directory:
            file = Path(directory) / "plan.json"
            changed = {"paths": {"configuration": "c", "preflight": "p", "output": "o"},
                       "maximum_spend": {"USD": "100"}}
            digest = live.api.digest(live.meter.canonical(changed))
            write_json(file, {"plan": changed, "sha256": digest})
            current = dict(changed, maximum_spend={"USD": "12"})
            with patch.object(live, "prepare_plan", return_value=(current, {}, {}, {})):
                with self.assertRaisesRegex(ValueError, "execution inputs"):
                    live.check_plan(file, digest)

    def test_plan_pins_the_validated_preflight_summary_and_requires_bound_ledgers(self):
        with TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            configuration = root / "configuration.json"
            configuration.touch()
            preflight = root / "verified-replay"
            preflight.mkdir()
            replay_plan = {
                "paths": {"frozen": str(root / "frozen" / "manifest.json"),
                          "public": str(root / "public" / "manifest.json")},
                "runner_sha256": {},
                "models": [{"model": "local", "arm_order": ["minimal", "jiguang"]}],
            }
            digest = live.api.digest(live.meter.canonical(replay_plan))
            write_json(preflight / "manifest.json", {"plan": replay_plan, "sha256": digest})
            summary = preflight / "summary.json"
            write_json(summary, {
                "offline": True, "passed": True, "manifest_sha256": digest, "model_service_requests": 0,
                "runs": [{"model": "local", "arm": arm,
                          "held_fee": None, "stage_stop": None, "complete_delivery": True,
                          "independent": {"passed": True}} for arm in ("minimal", "jiguang")],
            })
            receipt_audit = {"source_summary_sha256": file_hash(summary), "unstarted_arms": [],
                             "runs": [{"trace": "matched", "independent_status": "passed"}] * 2}
            with (patch.object(live.h4, "prepare_plan", return_value=(replay_plan, {}, {}, {})),
                  patch.object(live, "audit_comparison", return_value=receipt_audit)):
                plan, _, _, _ = live.prepare_plan(configuration, preflight, root / "new-run")
                self.assertEqual(plan["preflight"], {"manifest_sha256": digest,
                                                       "summary_sha256": file_hash(summary)})
                self.assertEqual(Path(plan["paths"]["driver"]), preflight / "candidate-driver")
                self.assertFalse(plan["offline_only"])
                for name in ("phase_c.py", "holdout.py", "judge.py", "shared.py"):
                    self.assertEqual(plan["runner_sha256"][name], file_hash(live.meter.FOLDER / name))
                self.assertFalse((root / "new-run").exists())
                receipt_audit["runs"][0] = {"trace": "incomplete", "independent_status": "passed"}
                with self.assertRaisesRegex(ValueError, "matching ledgers"):
                    live.prepare_plan(configuration, preflight, root / "new-run")

    def test_existing_execution_directory_prevents_any_transport(self):
        with TemporaryDirectory() as directory:
            plan = {"paths": {"output": directory}}
            with self.assertRaises(FileExistsError):
                live.run_comparison(plan, "digest", {}, {}, {}, lambda *_: self.fail("Unexpected dispatch"))

    def test_inherited_local_dependency_change_invalidates_an_approved_plan(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "metered_h4.py").write_text("import adapter\n")
            (root / "adapter.py").write_text("from tariffs import daily\n")
            tariff = root / "tariffs.py"
            tariff.write_text("daily = 2\n")
            pinned = live.local_runner_hashes(root)
            self.assertEqual(set(pinned), {"metered_h4.py", "adapter.py", "tariffs.py"})
            source = {"paths": {"configuration": "c", "preflight": "p", "output": "o"},
                      "runner_sha256": pinned}
            digest = live.api.digest(live.meter.canonical(source))
            plan = root / "plan.json"
            write_json(plan, {"plan": source, "sha256": digest})
            tariff.write_text("daily = 3\n")
            current = dict(source, runner_sha256=live.local_runner_hashes(root))
            with patch.object(live, "prepare_plan", return_value=(current, {}, {}, {})):
                with self.assertRaisesRegex(ValueError, "execution inputs"):
                    live.check_plan(plan, digest)

    def test_validate_does_not_read_credentials_or_enter_the_transport(self):
        with (patch("sys.argv", ["metered_h4", "validate", "--plan", "local.json"]),
              patch("sys.stdout", new_callable=StringIO) as stdout,
              patch.object(live, "check_plan", return_value=({}, "checked-digest", {}, {}, {})),
              patch.object(live.os, "getenv", side_effect=AssertionError("Unexpected credential access")),
              patch.object(live, "run_comparison", side_effect=AssertionError("Unexpected transport"))):
            self.assertEqual(live.main(), 0)
            self.assertEqual(stdout.getvalue().strip(), "checked-digest")

    def test_spend_reports_held_and_settled_amounts_separately(self):
        runs = [
            {"currency": "USD", "settled_fee_upper_bound": "1.25", "held_fee": None},
            {"currency": "USD", "settled_fee_upper_bound": "0", "held_fee": "0.50"},
            {"currency": "CNY", "settled_fee_upper_bound": "3", "held_fee": "1"},
        ]
        self.assertEqual(live.spend(runs, "USD"),
                         {"settled_upper_bound": "1.25", "unsettled_reservations": "0.50"})

    def test_read_only_ledger_reports_an_undelivered_hold_without_summary_or_credentials(self):
        with TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            live_manifest(root)
            arm = root / "gpt-6.2-sol" / "minimal"
            arm.mkdir(parents=True)
            for attempt, settled in [(1, True), (2, False)]:
                body = b'{"model":"gpt-6.2-sol"}'
                (arm / f"request-{attempt:02}.json").write_bytes(body)
                started = {"attempt": attempt, "request_sha256": live.api.digest(body), "request_bytes": len(body),
                           "reserved_input": 250000, "reserved_output": 4096, "reserved_usd": "1.45"}
                live.api.append_json(arm / "provider-journal.jsonl", dict(started, kind="attempt_started"))
                if settled:
                    live.api.append_json(arm / "provider-journal.jsonl", dict(
                        started, kind="attempt_finished", fee_usd="0.31", input_tokens=120001,
                        output_tokens=210, cache_read_tokens=50, cache_write_tokens=0,
                        result="forwarded_to_responses_decoder",
                    ))
            with (arm / "provider-journal.jsonl").open("ab") as stream:
                stream.write(b'{"kind":"attempt_finished"')
            with (patch("sys.argv", ["metered_h4", "audit-ledger", "--output", str(root)]),
                  patch("sys.stdout", new_callable=StringIO) as stdout,
                  patch.object(live.os, "getenv", side_effect=AssertionError("Unexpected credential access")),
                  patch.object(live, "run_comparison", side_effect=AssertionError("Unexpected transport"))):
                self.assertEqual(live.main(), 0)
                report = json.loads(stdout.getvalue())
            self.assertEqual(report["spend"]["USD"],
                             {"settled_upper_bound": "0.31", "unsettled_reservations": "1.45"})
            attempts = report["arms"][0]["attempts"]
            self.assertEqual([row["state"] for row in attempts], ["settled", "reservation_only"])
            self.assertEqual(attempts[0]["input_tokens"], 120001)
            self.assertTrue(report["arms"][0]["incomplete_trailing_record"])
            self.assertFalse((root / "summary.json").exists())

    def test_hard_exit_after_real_reserve_preserves_binding_and_hold(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            live_manifest(root)
            selected = root / "glm-5.4" / "minimal"
            selected.mkdir(parents=True)
            program = """
import os
from pathlib import Path
import sys

from phase_a import BINDINGS
from test_scoped_exchange import arm, packet

binding = BINDINGS[2]
active = arm(Path(sys.argv[1]), binding, [])
active.exchange(packet(binding))
active.transport = lambda *_: os._exit(86)
active.exchange(packet(binding))
"""
            process = subprocess.run([sys.executable, "-B", "-c", program, str(selected)],
                                     cwd=live.meter.FOLDER, capture_output=True, text=True, timeout=10)
            self.assertEqual(process.returncode, 86, process.stderr)
            self.assertFalse((root / "summary.json").exists())
            report = live.audit_ledger(root)
            attempts = report["arms"][4]["attempts"]
            self.assertEqual([row["state"] for row in attempts], ["settled", "reservation_only"])
            self.assertTrue(all(row["request_body_verified"] for row in attempts))
            self.assertEqual(attempts[0]["input_tokens"], 100)
            self.assertEqual(attempts[0]["output_tokens"], 64)
            self.assertEqual(report["spend"]["USD"]["unsettled_reservations"], "0")
            self.assertEqual(report["spend"]["CNY"], {
                "settled_upper_bound": attempts[0]["settled_fee_upper_bound"],
                "unsettled_reservations": attempts[1]["reserved_fee"],
            })
            (selected / "request-02.json").write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "journal line 3: Recorded request bytes"):
                live.audit_ledger(root)

    def test_missing_usage_and_reported_overrun_have_different_accounting(self):
        from test_scoped_exchange import arm, packet

        for fault, state, reason in (
            ("interrupted", "finished_unsettled", "missing_total_usage"),
            ("overrun", "settled", "reported_usage_exceeded_reservation"),
        ):
            with self.subTest(fault=fault), TemporaryDirectory() as directory:
                root = Path(directory)
                live_manifest(root)
                model = live.api.BINDINGS[0]
                selected = root / model.model / "minimal"
                selected.mkdir(parents=True)
                with patch("sys.stdout"), self.assertRaisesRegex(live.api.StopStage, reason):
                    arm(selected, model, [], fault=fault).exchange(packet(model))
                report = live.audit_ledger(root)
                item, = report["arms"][0]["attempts"]
                self.assertEqual(item["state"], state)
                self.assertEqual(item["result"], reason)
                if fault == "overrun":
                    self.assertEqual(item["input_tokens"], 6000)
                    self.assertIsNone(item["held_reservation"])
                else:
                    self.assertIsNone(item["settled_fee_upper_bound"])
                    self.assertEqual(item["held_reservation"], item["reserved_fee"])


if __name__ == "__main__":
    unittest.main()
