import copy
from pathlib import Path
import tempfile
import unittest

from diagnostic_checkpoint import automatic_windows, caller_window, current_failure, diagnostic_symbol


class DiagnosticSelection(unittest.TestCase):
    def test_current_failure_requires_matching_proof(self):
        snapshot = {"fingerprint": "current", "head": "pin"}
        proof = {"before": snapshot, "after": snapshot, "task_revision": 1,
                 "criterion_id": "quality", "argv": ["quality"], "exit_code": 1}
        status = {"task": {"id": "task", "revision": 1,
                           "acceptance_criteria": [{"id": "quality", "argv": ["quality"]}]},
                  "current_missing_checks": [{"criterion_id": "quality", "reason": "failed"}],
                  "report": {"workspace_snapshot": snapshot},
                  "pending_operation": None, "pending_batch": None, "pending_approval": None}
        event = {"kind": "tool_finished", "seq": 19, "task_id": "task",
                 "result": {"status": "error", "verification_evidence": proof, "output": "diagnostic"}}
        self.assertEqual(current_failure(status, [event], "quality"), (19, event["result"]))
        for key, value in (
            ("after", {"fingerprint": "old", "head": "pin"}),
            ("argv", ["other"]),
            ("exit_code", None),
            ("task_revision", 2),
            ("legacy", True),
        ):
            with self.subTest(key=key):
                mismatch = copy.deepcopy(event)
                mismatch["result"]["verification_evidence"][key] = value
                self.assertIsNone(current_failure(status, [event, mismatch], "quality"))
        self.assertIsNone(current_failure({**status, "pending_operation": {}}, [event], "quality"))
        self.assertIsNone(current_failure({**status, "current_missing_checks": []}, [event], "quality"))

    def test_windows_include_secondary_spans_but_stay_in_scope(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch).resolve()
            repo = root / "repo"
            repo.mkdir()
            outside = root / "outside.rs"
            outside.touch()
            (repo / "escape.rs").symlink_to(outside)
            for name in ("call", "definition", "extra", "fourth", "fifth"):
                (repo / f"{name}.rs").touch()
            output = "\n".join((
                "--> ../outside.rs:1:1",
                f"--> {outside}:1:1",
                "--> escape.rs:1:1",
                "--> call.rs:12:5",
                "--> call.rs:15:10",
                f"::: {repo / 'definition.rs'}:89:1",
                "--> extra.rs:5:4",
                "--> fourth.rs:7:3",
                "--> fifth.rs:1:3",
            ))
            windows, anchors = automatic_windows(repo, output)
            self.assertEqual(windows, [("call.rs", 2, 28), ("definition.rs", 79, 105),
                                       ("extra.rs", 1, 21), ("fourth.rs", 1, 23)])
            self.assertEqual(anchors[:3], [("call.rs", 12), ("call.rs", 15), ("definition.rs", 89)])
            self.assertEqual(automatic_windows(repo, "no source locations"), ([], []))
            self.assertEqual(automatic_windows(repo, f"Diff in {repo / 'call.rs'}:9:"),
                             ([("call.rs", 1, 25)], [("call.rs", 9)]))

    def test_symbol_lookup_requires_a_function_in_the_diagnostic(self):
        with tempfile.TemporaryDirectory() as scratch:
            repo = Path(scratch).resolve()
            (repo / "definition.rs").touch()
            (repo / "caller.rs").touch()
            self.assertEqual(diagnostic_symbol(repo, "--> definition.rs:12:1\n12 | / async fn status("),
                             "definition::status")
            self.assertIsNone(diagnostic_symbol(repo, "--> definition.rs:12:1\n11 | / fn unrelated("))
            self.assertEqual(caller_window(repo, "definition.rs:12:fn status(\ncaller.rs:40:definition::status(",
                                           [("definition.rs", 2, 28)]), ("caller.rs", 30, 56))


if __name__ == "__main__":
    unittest.main()
