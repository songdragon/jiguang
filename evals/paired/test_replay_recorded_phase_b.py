from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import replay_recorded_phase_b as replay
from shared import write_json


class RecordedPhaseBTest(unittest.TestCase):
    def test_expected_answer_comes_from_active_source_rows(self):
        anchors, answer = replay.fixture_answer({
            "generated/part-01.idx": "ACTIVE BASE region=current quantity=13\nROW RETIRED BASE region=old quantity=2\n",
            "generated/part-05.idx": "ACTIVE MULTIPLIER factor=7\n",
            "generated/part-09.idx": "ACTIVE ADJUSTMENT delta=2\n",
        })
        self.assertEqual(anchors["early"], "ACTIVE BASE region=current quantity=13")
        self.assertEqual(answer, {"region": "current", "factor": 7, "adjustment": 2, "result": 93})

    def test_refuses_fixture_scope_or_command_changes_before_reading_git(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            for names, argv in (
                (["../outside"], ["/bin/test", "-f", "generated/part-09.idx"]),
                ([f"generated/part-{i:02}.idx" for i in range(1, 10)], ["/usr/bin/false"]),
            ):
                with self.subTest(names=names, argv=argv):
                    write_json(root / "fixture.json", {
                        "model": "gpt-6.2-sol", "seed_paths": names,
                        "task": {"allowed_commands": [],
                                 "acceptance_criteria": [{"id": "fixture-present", "argv": argv}]},
                    })
                    with patch.object(replay, "command", side_effect=AssertionError("Unexpected Git access")):
                        with self.assertRaisesRegex(ValueError, "file scope or verification command"):
                            replay.restore_fixture(root, root / "output", "gpt-6.2-sol")
                    self.assertFalse((root / "output").exists())

    def test_rust_ledger_must_preserve_unknown_cache_receipts(self):
        expected = {"historical_usage": {
            "input_tokens": 100, "output_tokens": 9, "cache_read_tokens": 0, "cache_write_tokens": None,
        }}
        event = {"kind": "model_finished", "usage": {"input_tokens": 100, "output_tokens": 9},
                 "cache_usage": {"read_tokens": 0, "written_tokens": None}}
        replay.confirm_run_usage([event], [expected])
        changed = dict(event, cache_usage={"read_tokens": 0, "written_tokens": 0})
        with self.assertRaisesRegex(ValueError, "disagrees with the historical usage"):
            replay.confirm_run_usage([changed], [expected])
        with self.assertRaisesRegex(ValueError, "does not account for each recorded"):
            replay.confirm_run_usage([], [expected])


if __name__ == "__main__":
    unittest.main()
