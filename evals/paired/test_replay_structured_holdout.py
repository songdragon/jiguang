"""Guard the boundary between a recorded failure and a scripted repair."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from replay_holdout_behavior import CHECK, MARKER, TEST
from replay_structured_holdout import active_diagnostic, focused_source_reads, missing_edit_sources
from shared import file_hash


class TestBehaviorFeedback(unittest.TestCase):
    def test_repair_requires_a_named_failed_execution_visible_in_the_request(self):
        failure = {"criterion": CHECK, "status": "error",
                   "named": {"name": TEST, "status": "not_passed"}}
        payload = MARKER + b"continuation omitted the adjacent result"
        self.assertTrue(active_diagnostic(payload, failure))
        self.assertFalse(active_diagnostic(b"no diagnosis in this request", failure))
        for inconsistent in (
            dict(failure, criterion="public-build"),
            dict(failure, status="ok"),
            dict(failure, named={"name": TEST, "status": "unknown"}),
            dict(failure, named={"name": "other_test", "status": "not_passed"}),
        ):
            with self.subTest(receipt=inconsistent):
                self.assertFalse(active_diagnostic(payload, inconsistent))

    def test_a_version_without_the_source_fragment_does_not_enable_a_write(self):
        digest = "a" * 64
        edit = {"expected_sha256": digest, "old": "    return left;\n}\n"}
        action = ("apply_patch", {"edits": [edit]})
        wrapped = {"content": [json.dumps({"version": digest})]}
        self.assertEqual(missing_edit_sources(wrapped, action), [edit])
        wrapped["content"].append("Observed read:\n" + json.dumps({
            "source": "14 |     return left;\n15 | }\n",
        }))
        self.assertEqual(missing_edit_sources(wrapped, action), [])
        wrapped["content"][0] = json.dumps({"version": "b" * 64})
        self.assertEqual(missing_edit_sources(wrapped, action), [edit])

    def test_read_keeps_nearby_hunks_in_the_same_observation(self):
        with TemporaryDirectory() as directory:
            repo = Path(directory)
            path = repo / "fixture.rs"
            path.write_text("one\nold left\ntwo\nthree\nold right\n")
            edits = [{"path": path.name, "expected_sha256": file_hash(path), "old": fragment}
                     for fragment in ("old left\n", "old right\n")]
            read = set()
            self.assertEqual(focused_source_reads(repo, edits, read), [
                ("read_file", {"path": path.name, "start_line": 1, "end_line": 5}),
            ])
            with self.assertRaisesRegex(AssertionError, "still absent"):
                focused_source_reads(repo, edits, read)
