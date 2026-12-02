"""Exercise closeout gating and real local verifier settlement without paid models."""

import json
import os
from pathlib import Path
import tempfile
import unittest

from closeout_reserve import (
    CLOSEOUT_STEPS, CLOSEOUT_TOKENS, CLOSEOUT_TOOLS, RUNS, bench,
    closeout_gate, coding_budget, probe_checks,
)


class GateTests(unittest.TestCase):
    def test_configured_totals_match_existing_benchmark(self):
        budget = coding_budget()
        for flag, reserve in (("--max-tokens", CLOSEOUT_TOKENS), ("--max-steps", CLOSEOUT_STEPS),
                              ("--max-tools", CLOSEOUT_TOOLS)):
            combined = RUNS * int(budget[budget.index(flag) + 1]) + reserve
            self.assertEqual(combined, RUNS * int(bench.BUDGET[bench.BUDGET.index(flag) + 1]))

    def test_requires_an_effective_settled_write_and_changed_snapshot(self):
        initial = {"fingerprint": "before"}
        final = {"outcome": "budget_exhausted", "pending_operation": None,
                 "pending_batch": None, "pending_approval": None,
                 "report": {"workspace_snapshot": {"fingerprint": "after"}}}
        start = {"kind": "run_started", "run": {"baseline": initial, "model": {"provider": "messages"}}}
        edit = {"kind": "tool_started", "intent": {"execution_id": "edit",
                "effect": {"files": [{"before": "old", "after": "new"}]}}}
        result = {"kind": "tool_finished", "execution_id": "edit", "result": {"status": "error"}, "seq": 3}
        self.assertEqual(closeout_gate(final, [start, edit, result]), "no_confirmed_write")
        result["result"]["status"] = "ok"
        self.assertIsNone(closeout_gate(final, [start, edit, result]))
        self.assertEqual(closeout_gate({**final, "pending_batch": {}}, [start, edit, result]),
                         "pending_tool_state")
        final["report"]["workspace_snapshot"] = initial
        self.assertEqual(closeout_gate(final, [start, edit, result]), "no_current_changed_snapshot")


class ProbeTests(unittest.TestCase):
    def setUp(self):
        value = os.environ.get("JIGUANG_EVAL_BINARY")
        if not value:
            self.skipTest("Set JIGUANG_EVAL_BINARY to exercise the local CLI.")
        self.runner = Path(value).resolve(strict=True)
        self.temp = tempfile.TemporaryDirectory(prefix="jiguang-reserve-check-")
        self.addCleanup(self.temp.cleanup)
        self.out = Path(self.temp.name)
        self.workspace = self.out / "workspace"
        self.workspace.mkdir()
        bench.succeeded(bench.run(["git", "init", "-q", "--template="], self.workspace))
        (self.workspace / "fixture.txt").write_text("original\n")
        bench.succeeded(bench.run(["git", "add", "fixture.txt"], self.workspace))
        bench.succeeded(bench.run(["git", "-c", "user.name=Test", "-c", "user.email=eval@example.invalid",
                                   "-c", "commit.gpgsign=false", "commit", "-qm", "Initial"], self.workspace))

    def seed(self, commands):
        script = self.out / "seed.json"
        bench.write_json(script, [{"action": "needs_input", "message": "Check the workspace."}])
        args = []
        for criterion_id, argv in commands.items():
            args.extend(["--accept", json.dumps({
                "id": criterion_id, "requirement": f"Run {criterion_id}", "argv": argv,
            })])
        result = bench.cli(self.runner, self.workspace, self.out / "state",
                           "run", "Verification fixture", *args, "--fake-script", script)
        self.assertEqual(result.returncode, 1, result.stderr)
        return json.loads(bench.status(self.runner, self.out))

    def test_records_success_and_failure_and_skips_already_current_attempts(self):
        commands = {"behavior": ["/usr/bin/true"], "quality": ["/usr/bin/false"]}
        before = self.seed(commands)
        after, probe = probe_checks(self.out, self.runner, before, commands)
        self.assertTrue(probe["stable"])
        self.assertEqual([check["exit_code"] for check in probe["executed"]], [0, 1])
        self.assertEqual(after["current_missing_checks"], [{"criterion_id": "quality", "reason": "failed"}])
        _, replay = probe_checks(self.out, self.runner, after, commands)
        self.assertEqual(replay["executed"], [])

    def test_stops_when_a_registered_check_changes_the_workspace(self):
        commands = {"behavior": ["python3", "-c",
                    "from pathlib import Path; Path('fixture.txt').write_text('changed')"]}
        before = self.seed(commands)
        after, probe = probe_checks(self.out, self.runner, before, commands)
        self.assertFalse(probe["stable"])
        self.assertNotEqual(after["report"]["workspace_snapshot"], before["report"]["workspace_snapshot"])


if __name__ == "__main__":
    unittest.main()
