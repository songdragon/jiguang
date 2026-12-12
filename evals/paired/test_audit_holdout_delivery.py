import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import audit_holdout_delivery as audit
from shared import file_hash, write_json


def snapshot(fingerprint):
    return {"head": "baseline-commit", "fingerprint": fingerprint}


class Trace:
    check = {"id": audit.CHECK, "argv": ["cargo", "test"]}
    task = {"id": "engineering-H2", "revision": 1, "acceptance_criteria": [check]}
    baseline = snapshot("baseline")

    def __init__(self):
        self.events = []
        self.add("run_started", run={"task_revision": 1, "baseline": self.baseline,
                                     "model": {"model": "test"}})

    def add(self, kind, **fields):
        seq = len(self.events) + 2
        event = dict(fields, kind=kind, run_id="run", task_id=self.task["id"], seq=seq, at_ms=seq * 10)
        self.events.append(event)
        return event

    def tool(self, call, effect, result, native=True):
        execution = str(len(self.events))
        intent = dict(execution_id=execution, batch_id=execution, call=call, effect=effect)
        if native:
            intent["replay"] = {"id": "provider-call"}
        self.add("tool_batch_accepted", batch_id=execution, calls=[intent])
        self.add("tool_started", intent=intent)
        return self.add("tool_finished", execution_id=execution, result=result)

    def write(self, previous, changed):
        return self.tool({"tool": "apply_patch"}, {"files": [{"before": previous, "after": changed}]},
                         {"status": "ok"})

    def verify(self, current, *, status="passed", native=True, **overrides):
        evidence = dict(task_revision=1, criterion_id=audit.CHECK, argv=self.check["argv"],
                        before=current, after=current, isolated_input=current,
                        cargo_test={"name": audit.TEST, "status": status},
                        exit_code=0 if status == "passed" else 101)
        evidence.update(overrides)
        event = self.tool({"tool": "verify", "criterion_id": audit.CHECK}, "command",
                          {"status": "ok" if status == "passed" else "error",
                           "verification_evidence": evidence}, native=native)
        return evidence, event

    def finish(self, current, proof=None, missing_checks=()):
        verified = [{"criterion_id": audit.CHECK, "evidence": proof}] if proof else []
        self.add("run_settled", report={"outcome": "completed", "workspace_snapshot": current,
                                      "missing_checks": list(missing_checks), "verified_checks": verified})

    def audit(self, **row):
        return audit.audit_run(self.events, self.task,
                               dict({"model": "test", "outcome": "completed", "stage_stop": None,
                                     "independent_status": "passed", "request_receipts": []}, **row))


class HoldoutDeliveryAuditTest(unittest.TestCase):
    missing = {"criterion_id": audit.CHECK, "reason": "not_run"}

    def test_baseline_failure_and_late_named_pass_are_separate_milestones(self):
        trace = Trace()
        trace.add("model_started", attempt=1)
        trace.verify(trace.baseline, status="not_passed")
        trace.add("model_started", attempt=2)
        trace.write("same", "same")
        trace.add("model_started", attempt=3)
        write = trace.write("old", "new")
        trace.add("model_started", attempt=4)
        proof, verified = trace.verify(snapshot("edited"), native=False)
        trace.finish(snapshot("edited"), proof)
        result = trace.audit()
        self.assertTrue(result["baseline_behavior_failed"])
        self.assertEqual(result["first_disk_edit"]["seq"], write["seq"])
        self.assertEqual(result["first_disk_edit"]["attempt"], 3)
        self.assertEqual(result["first_disk_edit"]["origin"], "model")
        self.assertEqual(result["first_changed_behavior_pass"]["seq"], verified["seq"])
        self.assertEqual(result["first_changed_behavior_pass"]["origin"], "runtime")
        self.assertEqual(result["final_changed_behavior_pass"], result["first_changed_behavior_pass"])
        self.assertEqual(result["shadow_completion"], "would_allow")
        self.assertFalse(result["repair_after_closeout_gap"])

    def test_requires_the_named_test_and_exact_isolated_current_input(self):
        for overrides in ({"no_tests_executed": True}, {"cargo_test": None},
                          {"isolated_input": snapshot("other")}, {"after": snapshot("other")},
                          {"task_revision": 0}, {"legacy": True}, {"argv": ["cargo", "check"]}):
            trace = Trace()
            with self.subTest(overrides=overrides):
                trace.write("old", "new")
                trace.verify(snapshot("edited"), **overrides)
                trace.finish(snapshot("edited"), missing_checks=[self.missing])
                self.assertIsNone(trace.audit()["first_changed_behavior_pass"])

    def test_stale_proof_preserves_first_pass_but_cannot_prove_final(self):
        trace = Trace()
        trace.write("old", "new")
        trace.verify(snapshot("edited"))
        trace.write("new", "newer")
        stale = dict(self.missing, reason="workspace_changed")
        trace.finish(snapshot("edited-again"), missing_checks=[stale])
        result = trace.audit()
        self.assertIsNotNone(result["first_changed_behavior_pass"])
        self.assertIsNone(result["final_changed_behavior_pass"])
        self.assertEqual(result["shadow_completion"], "would_reject")
        self.assertEqual(result["shadow_missing_checks"], [stale])

    def test_shadow_verdict_is_independent_of_hidden_result(self):
        trace = Trace()
        trace.write("old", "new")
        trace.finish(snapshot("edited"), missing_checks=[self.missing])
        for verdict in ("passed", "failed"):
            with self.subTest(verdict=verdict):
                result = trace.audit(independent_status=verdict)
                self.assertEqual(result["shadow_completion"], "would_reject")
                self.assertFalse(result["repair_after_closeout_gap"])
        with self.assertRaisesRegex(ValueError, "different model"):
            trace.audit(model="wrong")

    def test_repair_attribution_requires_gap_failed_behavior_edit_and_independent_pass(self):
        trace = Trace()
        trace.write("old", "bad")
        trace.add("model_started", attempt=1)
        gap = trace.add("completion_evaluated", snapshot=snapshot("bad"),
                        missing=[audit.CHECK], missing_checks=[self.missing])
        trace.verify(snapshot("bad"), status="not_passed")
        trace.add("model_started", attempt=2)
        trace.write("bad", "good")
        proof, _ = trace.verify(snapshot("repaired"))
        trace.finish(snapshot("repaired"), proof)
        receipt = {"attempt": 2, "terminal": True, "input_tokens": 20, "output_tokens": 5}
        result = trace.audit(request_receipts=[receipt])
        self.assertTrue(result["repair_after_closeout_gap"])
        self.assertEqual(result["post_failure_to_pass_usage"],
                         {"requests": 1, "input_tokens": 20, "output_tokens": 5})
        self.assertIsNone(trace.audit(request_receipts=[dict(receipt, terminal=False)])
                          ["post_failure_to_pass_usage"])
        self.assertFalse(trace.audit(independent_status="failed")["repair_after_closeout_gap"])
        gap["snapshot"] = snapshot("other")
        self.assertFalse(trace.audit()["repair_after_closeout_gap"])

    def test_arm_requires_matched_ledger_and_distinguishes_stopped_capture(self):
        trace = Trace()
        with TemporaryDirectory() as temporary:
            root = Path(temporary)
            candidate = root / "candidate.patch"
            candidate.write_bytes(b"")
            row = {"model": "test", "arm": "minimal", "patch_sha256": file_hash(candidate),
                   "outcome": None, "stage_stop": "transport_stop"}
            write_json(root / "result.json", row)
            capture = root / "events.jsonl"
            capture.write_text(json.dumps(trace.events[0]) + "\n")
            created = {"kind": "task_created", "task": trace.task}
            with patch.object(audit, "durable_events", return_value=[created, *trace.events, {}]):
                self.assertEqual(audit.audit_arm(root, "H2", row)["trace"], "incomplete")
            with patch.object(audit, "durable_events", return_value=[created, {}]):
                with self.assertRaisesRegex(ValueError, "differ from the durable ledger"):
                    audit.audit_arm(root, "H2", row)


if __name__ == "__main__":
    unittest.main()
