import json
import unittest

import phase_a as api
from phase_c import ScopeDenied
from replay_holdout_pair import fragments, require_scope


class HoldoutScopeTest(unittest.TestCase):
    allowed = frozenset({"crates/jiguang-core/src/approved.rs"})

    def response(self, binding, calls):
        if binding.responses:
            blocks = [
                {"type": "function_call", "name": name, "arguments": json.dumps(args)}
                for name, args in calls
            ]
        else:
            blocks = [
                {"type": "tool_use", "name": name, "input": args} for name, args in calls
            ]
        return api.Reply(output=blocks)

    def test_exact_scope_is_applied_to_every_write_in_each_protocol(self):
        path, = self.allowed
        authorized = ("apply_patch", {"edits": [{"path": path}]})
        reads = [("read_file", {"path": "Cargo.toml"}), ("verify", {"criterion_id": "public-build"})]
        for binding in api.BINDINGS:
            with self.subTest(binding=binding.model):
                require_scope(self.response(binding, [*reads, authorized]), binding, self.allowed)
                for denied in (
                    ("apply_patch", {"edits": [{"path": path}, {"path": "crates/jiguang-core/src/not-approved.rs"}]}),
                    ("create_file", {"path": "./" + path}),
                    ("create_file", {"path": ["bad type"]}),
                    ("apply_patch", {"edits": [{}]}),
                    ("run_command", {"argv": ["cargo", "check"]}),
                ):
                    with self.assertRaises(ScopeDenied):
                        require_scope(self.response(binding, [authorized, denied]), binding, self.allowed)

    def test_reference_fragments_are_unique_and_reconstruct_multi_region_unicode_text(self):
        before = "".join(f"行 {index}: value\n" for index in range(30))
        after = before.replace("行 3:", "行 3 更新:").replace("行 24: value\n", "")
        edits = fragments(before, after)
        self.assertEqual(len(edits), 2)
        result = before
        for old, new in edits:
            self.assertEqual(before.count(old), 1)
            result = result.replace(old, new, 1)
        self.assertEqual(result, after)


if __name__ == "__main__":
    unittest.main()
