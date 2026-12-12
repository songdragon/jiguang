from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import replay_h4_pair as replay
from shared import file_hash, git, tree, write_json


class H4ReplayTest(unittest.TestCase):
    edit = ("apply_patch", {"edits": [{"path": replay.ENTRYPOINT, "old": "fn previous() {}"}]})
    new_file = ("create_file", {"path": "tests/artifact_export.rs", "contents": "integration test"})

    def test_binds_the_public_asset_without_changing_inherited_budget(self):
        with TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            driver, frozen, public, out = (root / name for name in
                                            ("driver", "private/frozen.json", "public/manifest.json", "out"))
            public.parent.mkdir()
            probe = public.parent / "H4.rs"
            probe.write_text("fn public_behavior() {}")
            write_json(public, {
                "holdout_manifest_sha256": "sealed", "assets": {"H4.rs": file_hash(probe)},
                "criterion": {"id": replay.behavior.CHECK, "test": replay.behavior.TEST},
            })
            inherited = {
                "paths": {"driver": str(driver), "output": str(root / "live")},
                "inputs_sha256": {"driver": "exact-driver"}, "runner_sha256": {},
                "models": [{"model": "local-fixture"}], "limits_per_arm": {"steps": 1000},
            }
            case = {"id": "H4", "paths": ["crates/main.rs"]}
            with (patch.object(replay.meter, "check_plan", return_value=(inherited, "h2-config", {}, {})),
                  patch.object(replay, "FROZEN_SHA", "sealed"),
                  patch.object(replay, "PUBLIC_SHA", file_hash(public)),
                  patch.object(replay.holdout, "load_frozen",
                               return_value={"tree": "frozen-tree", "cases": [case], "runtime": {}}),
                  patch.object(replay, "runtime", return_value={})):
                plan, _, sealed_case, _ = replay.prepare_plan(root / "h2", frozen, public, out)
                self.assertTrue(plan["offline_only"])
                self.assertEqual(plan["configuration_sha256"], "h2-config")
                self.assertEqual(plan["models"], inherited["models"])
                self.assertEqual(plan["limits_per_arm"], inherited["limits_per_arm"])
                self.assertEqual(plan["case_write_paths"], sealed_case["paths"])
                self.assertEqual(inherited["paths"]["output"], str(root / "live"))
                probe.write_text("changed")
                with self.assertRaisesRegex(ValueError, "Frozen asset does not match"):
                    replay.prepare_plan(root / "h2", frozen, public, out)

    def test_neither_script_advances_from_an_unproven_baseline_failure(self):
        actions = [self.edit, self.new_file]
        for name in ("minimal", "jiguang"):
            arm = SimpleNamespace(name=name, events=[])
            script = replay.ScriptedExport(arm, actions, {"requirement": "Export bytes."})
            script.attempt = 2
            with patch.object(replay.behavior, "verification_receipts", return_value=[
                {"criterion": replay.behavior.CHECK, "status": "error", "named": None},
            ]):
                with self.assertRaisesRegex(AssertionError, "red test"):
                    script.calls({}, b"generic error")
            self.assertEqual(script.batch, actions)

    def test_new_file_shares_entrypoint_batch_and_needs_both_write_receipts(self):
        arm = SimpleNamespace(name="jiguang", events=[], root=Path("."))
        script = replay.ScriptedExport(arm, [self.edit, self.new_file], {"requirement": "Export bytes."})
        script.attempt = 4
        with patch.object(replay.structured, "edit_or_read", return_value=[self.edit]):
            self.assertEqual(script.calls({}, b""), [self.edit, self.new_file])
        self.assertEqual(script.pending_call_ids, ["h4_4_0", "h4_4_1"])
        with self.assertRaisesRegex(AssertionError, "did not fully settle"):
            script.confirm_previous_write()

    def test_records_a_fixture_failure_without_fabricating_a_model_reply(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            arm = SimpleNamespace(name="jiguang", events=[], root=root, stop=None)
            script = replay.ScriptedExport(arm, [self.edit, self.new_file], {"requirement": "Export bytes."})
            destination = root / "reply.sse"
            with (patch.object(replay.wire, "inspect_native_history"),
                  patch.object(script, "calls", side_effect=AssertionError("Missing receipt.")),
                  self.assertRaisesRegex(ValueError, "offline_fixture_contract_failed")):
                script(None, b"{}", destination, None)
            self.assertFalse(destination.exists())
            self.assertIn("Missing receipt.", (root / "fixture-error.txt").read_text())

    def test_resulting_tree_ignores_diff_format_but_distinguishes_edits(self):
        with TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            repo = root / "source"
            repo.mkdir()
            git(repo, "init", "-q")
            source = repo / "main.rs"
            source.write_text("fn main() {}")
            git(repo, "add", "main.rs")
            git(repo, "-c", "user.name=Pair", "-c", "user.email=pair@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "-qm", "base")
            archive = root / "base.tar"
            git(repo, "archive", "--format=tar", "--output", str(archive), "HEAD")
            original_tree = tree(repo)
            source.write_text("fn main() { println!(\"first\"); }")
            full, short, different = (root / name for name in ("full.patch", "short.patch", "other.patch"))
            full.write_bytes(git(repo, "diff", "--full-index", "HEAD"))
            short.write_bytes(git(repo, "diff", "--abbrev=7", "HEAD"))
            source.write_text("fn main() { println!(\"other\"); }")
            different.write_bytes(git(repo, "diff", "--abbrev=7", "HEAD"))
            self.assertNotEqual(file_hash(full), file_hash(short))
            case = {"paths": ["main.rs"]}
            first = replay.applied_tree(archive, original_tree, case, full, root)
            self.assertEqual(first, replay.applied_tree(archive, original_tree, case, short, root))
            self.assertNotEqual(first, replay.applied_tree(archive, original_tree, case, different, root))


if __name__ == "__main__":
    unittest.main()
