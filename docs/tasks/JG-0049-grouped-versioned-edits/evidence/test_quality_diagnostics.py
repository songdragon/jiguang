"""Regression for Cargo failures with the actionable diagnostic on stdout."""

from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] /
                       "JG-0040-long-self-development-evaluation" / "evidence"))
import public_status


class QualityDiagnosticsTest(unittest.TestCase):
    def test_failed_test_reports_progress_and_assertion_from_different_streams(self):
        ok = subprocess.CompletedProcess([], 0, "", "")
        failure = subprocess.CompletedProcess([], 101, "test check_state ... FAILED\n",
                                              "Running tests/completion_contract.rs\n")
        with patch.object(public_status, "run", side_effect=[ok, ok, failure]):
            with self.assertRaises(AssertionError) as caught:
                public_status.quality(Path("."), Path("target"))
        report = str(caught.exception)
        for text in ("cargo test exited with 101", "Running tests/completion_contract.rs",
                     "test check_state ... FAILED"):
            self.assertIn(text, report)

    def test_passing_quality_still_executes_all_three_commands(self):
        ok = subprocess.CompletedProcess([], 0, "", "")
        with patch.object(public_status, "run", return_value=ok) as run:
            public_status.quality(Path("."), Path("target"))
        self.assertEqual([call.args[0][1] for call in run.call_args_list], ["fmt", "clippy", "test"])


if __name__ == "__main__":
    unittest.main()
