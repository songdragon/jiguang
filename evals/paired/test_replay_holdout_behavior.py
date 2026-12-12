from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from shared import file_hash
from replay_holdout_behavior import repair_calls


class TestPublicBehaviorRepair(unittest.TestCase):
    def test_repair_requires_current_digest_and_changes_only_the_invalid_file(self):
        with TemporaryDirectory() as directory:
            repo = Path(directory)
            (repo / "keep.rs").write_text("unchanged\n")
            edited = repo / "patch.rs"
            edited.write_text("wrong guard\n")
            expected = {"keep.rs": b"unchanged\n", "patch.rs": b"corrected guard\n"}
            with self.assertRaisesRegex(AssertionError, "current source version"):
                repair_calls(repo, expected, b"stale read receipt")
            name, args = repair_calls(repo, expected, file_hash(edited).encode())[0]
            self.assertEqual(name, "apply_patch")
            self.assertEqual(args["edits"], [{
                "path": "patch.rs", "expected_sha256": file_hash(edited),
                "old": "wrong guard\n", "new": "corrected guard\n",
            }])
