import json
from pathlib import Path
import unittest

import phase_a as api
from brokered_verification import registered_check, require_matching_proof
from phase_c import ScopeDenied
from replay_full_holdout_pair import FullHoldoutArm, compare_pair, ordered_arms
from replay_holdout_pair import require_scope


class FullHoldoutPairTest(unittest.TestCase):
    path = "crates/jiguang-core/src/approved.rs"
    outside = "crates/jiguang-core/src/another.rs"

    def response(self, binding, calls):
        if binding.responses:
            return api.Reply(output=[
                {"type": "function_call", "name": name, "arguments": json.dumps(args)}
                for name, args in calls
            ])
        return api.Reply(output=[
            {"type": "tool_use", "name": name, "input": args} for name, args in calls
        ])

    def scope_arm(self, binding):
        return FullHoldoutArm("H2", "jiguang", Path("."), {}, None, 0,
                              binding=binding, allowed_paths=frozenset({self.path}))

    def test_old_guard_rejects_solution_metadata_new_guard_defers_its_validation(self):
        for binding in api.BINDINGS:
            with self.subTest(binding=binding.model):
                arm = self.scope_arm(binding)
                response = self.response(binding, [("submit_solution", {"solution": {}})])
                with self.assertRaises(ScopeDenied):
                    require_scope(response, binding, arm.allowed_paths)
                arm.check_scope(response)

    def test_malformed_write_data_reaches_core_but_outside_path_blocks_entire_batch(self):
        for binding in api.BINDINGS:
            with self.subTest(binding=binding.model):
                arm = self.scope_arm(binding)
                safe = ("apply_patch", {"edits": [{"path": self.path}]})
                schema_error = ("apply_patch", {"edits": [{"path": 7}, None, {}]})
                arm.check_scope(self.response(binding, [safe, schema_error]))
                for name, args in (
                    ("apply_patch", {"edits": [None, {"path": self.outside}]}),
                    ("create_file", {"path": "./" + self.path}),
                    ("edit_file", {"path": self.outside}),
                    ("write_file", {"path": self.outside}),
                    ("run_command", {"argv": ["cargo", "check"]}),
                    ("edit_line_ranges", {"version_id": 2, "edits": []}),
                ):
                    with self.assertRaises(ScopeDenied, msg=name):
                        arm.check_scope(self.response(binding, [safe, (name, args)]))

    def test_pair_checks_control_variables_but_allows_harness_outcomes_to_differ(self):
        baseline = dict(budget=1, model="local", arm="minimal", profile="baseline-v2", baseline="tree",
                        granted_commands=[], task_sha256="task", patch_sha256="patch", solutions=0)
        candidate = dict(baseline, arm="jiguang", profile="baseline-v4", solutions=1, dispatched_plans=1)
        compare_pair([baseline, candidate])
        for key in ("budget", "model", "profile", "baseline", "granted_commands", "task_sha256"):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                compare_pair([baseline, dict(candidate, **{key: "changed"})])
        self.assertEqual(ordered_arms(0), ("minimal", "jiguang"))
        self.assertEqual(ordered_arms(1), ("jiguang", "minimal"))


class VerificationBrokerTest(unittest.TestCase):
    check = {"id": "behavior", "argv": ["cargo", "test", "--locked", "--offline"]}
    request = {"execution_id": "verify-1", "criterion_id": "behavior", "timeout_ms": 1000,
               "snapshot": {"head": "head", "fingerprint": "now"}}
    events = [{"kind": "tool_started", "intent": {
        "execution_id": "verify-1", "effect": "command",
        "call": {"tool": "verify", "criterion_id": "behavior"},
    }}]

    def test_broker_binds_registered_id_to_pending_execution(self):
        checks = {"behavior": self.check}
        self.assertEqual(registered_check(self.request, self.events, checks), self.check)
        for request in (
            dict(self.request, execution_id="other"),
            dict(self.request, criterion_id="arbitrary"),
            dict(self.request, argv=["sh"]),
        ):
            with self.assertRaises(ValueError):
                registered_check(request, self.events, checks)
        with self.assertRaises(ValueError):
            registered_check(self.request, [], checks)

    def test_broker_rejects_stale_forged_and_unproven_success_receipts(self):
        snapshot = self.request["snapshot"]
        proof = {"criterion_id": self.check["id"], "task_revision": 1,
                 "argv": self.check["argv"], "before": snapshot, "isolated_input": snapshot}
        reply = {"execution_id": "verify-1", "result": {"status": "ok", "verification_evidence": proof}}
        require_matching_proof(reply, self.request, self.check, 1)
        for replacement in ({"task_revision": 2}, {"argv": ["true"]}, {"legacy": True},
                            {"isolated_input": {"head": "head", "fingerprint": "old"}}):
            with self.assertRaises(ValueError):
                require_matching_proof(dict(reply, result=dict(reply["result"],
                                                               verification_evidence=dict(proof, **replacement))),
                                       self.request, self.check, 1)
        with self.assertRaises(ValueError):
            require_matching_proof(dict(reply, result={"status": "ok"}), self.request, self.check, 1)
        require_matching_proof(dict(reply, result={"status": "error"}), self.request, self.check, 1)


if __name__ == "__main__":
    unittest.main()
