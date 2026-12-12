"""Check plan identity and serial, fail-closed scheduling without model traffic."""

from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import metered_holdout as runner
import phase_a as api
from shared import write_json


class MeteredHoldoutTest(unittest.TestCase):
    def setUp(self):
        self.plan = {
            "paths": {},
            "models": [
                {"model": "one", "per_arm_fee": "5", "arm_order": ["minimal", "jiguang"]},
                {"model": "two", "per_arm_fee": "1", "arm_order": ["jiguang", "minimal"]},
                {"model": "three", "per_arm_fee": "12", "arm_order": ["minimal", "jiguang"]},
            ],
        }
        self.digest = api.digest(runner.canonical(self.plan))

    def test_plan_digest_ignores_object_order_but_not_material_changes(self):
        with TemporaryDirectory() as temp:
            file = Path(temp) / "plan.json"
            # write_json sorts keys, as an editor or another JSON client might.
            write_json(file, {"plan": self.plan, "sha256": self.digest})
            with patch.object(runner, "prepare_plan", return_value=(self.plan, {}, {})):
                self.assertEqual(runner.check_plan(file)[1], self.digest)
            changed = dict(self.plan, changed_driver="altered")
            with patch.object(runner, "prepare_plan", return_value=(changed, {}, {})):
                with self.assertRaisesRegex(ValueError, "changed after planning"):
                    runner.check_plan(file)

    def test_serial_run_stops_on_accounting_failure_without_retrying_or_starting_other_arms(self):
        for reason in ("missing_total_usage", "reported_usage_exceeded_reservation", "currency_cap",
                       "resolved_model_changed", "effective_run_configuration_changed"):
            with self.subTest(reason=reason):
                entered, settled = [], []

                def trial(model, name, previous):
                    entered.append((model, name, previous))
                    # A completed model response may fail the task. The next arm
                    # still runs under its original independent budget.
                    outcome = "failed" if len(entered) == 1 else None
                    return {"stage_stop": reason if len(entered) == 2 else None, "outcome": outcome,
                            "resolved_model": "one-snapshot"}, Path("private.patch")

                rows = runner.execute_serial(self.plan, trial, settled.append)
                self.assertEqual(entered, [("one", "minimal", None), ("one", "jiguang", "one-snapshot")])
                self.assertEqual(len(rows), len(settled))
                self.assertEqual([item["stage_stop"] for item in settled], [None, reason])

    def test_preflight_needs_ordered_complete_arms_and_no_unsettled_reservation(self):
        rows = [{"model": model["model"], "arm": arm, "held_fee": None, "stage_stop": None,
                 "complete_delivery": True, "independent": {"passed": True}}
                for model in self.plan["models"] for arm in model["arm_order"]]
        evidence = {"offline": True, "passed": True, "manifest_sha256": self.digest, "runs": rows}
        runner.validate_preflight(evidence, self.plan, self.digest)
        for update in ({"runs": rows[1:]}, {"runs": rows[::-1]}, {"manifest_sha256": "old"},
                       {"runs": [dict(rows[0], held_fee="0.1"), *rows[1:]]}):
            with self.assertRaises(ValueError):
                runner.validate_preflight(dict(evidence, **update), self.plan, self.digest)

    def test_observed_budget_and_binding_must_match_before_transport(self):
        limits = runner.LIMITS
        window = {"context_tokens": 100, "input_tokens": None, "output_tokens": 25}
        model = {"model": "one", "endpoint": "https://example.invalid", "protocol": "responses",
                 "window": window, "thinking": "disabled"}
        budget = dict(steps=limits["steps"], tools=limits["tools"], seconds=limits["seconds"],
                      output_tokens=limits["output_per_request"],
                      task_tokens=limits["input"] + limits["output"], model_policy={"window": window})
        run = {"profile": "test", "granted_commands": [], "budget": budget,
               "model": {"model": model["model"], "endpoint": model["endpoint"],
                         "provider": "responses", "api_key_env": None}}
        runner.validate_run_start(run, "test", model, limits)
        for change in (
            {"profile": "other"},
            {"budget": dict(budget, tools=999)},
            {"model": dict(run["model"], endpoint="https://wrong.invalid")},
            {"model": dict(run["model"], api_key_env="UNEXPECTED")},
            {"granted_commands": [["other"]]},
        ):
            with self.assertRaisesRegex(api.StopStage, "effective_run_configuration_changed"):
                runner.validate_run_start(dict(run, **change), "test", model, limits)

    def test_compares_contracts_without_requiring_the_same_candidate_patch(self):
        contract = dict(profile="baseline-v2", arm="minimal", budget=1, model="one", baseline="head",
                        granted_commands=[], task_sha256="task")
        baseline = {"model": "one", "patch_sha256": "left", "contract": contract}
        candidate = {"model": "one", "patch_sha256": "right",
                     "contract": dict(contract, profile="baseline-v4", arm="jiguang")}
        runner.inspect_pairs([baseline, candidate])
        candidate["contract"]["budget"] = 2
        with self.assertRaisesRegex(ValueError, "budget"):
            runner.inspect_pairs([baseline, candidate])

    def test_independent_grader_uses_short_paths_and_reuses_a_patch_result(self):
        first, second = "a" * 64, "b" * 64
        rows = [{"outcome": "completed", "patch_sha256": digest} for digest in (first, first, second)]
        patches = [Path("one.patch"), Path("duplicate.patch"), Path("two.patch")]
        with TemporaryDirectory() as temp:
            out = Path(temp)
            with patch.object(runner.holdout, "grade", side_effect=[
                {"passed": True, "patch_sha256": first},
                {"passed": False, "patch_sha256": second},
            ]) as grade:
                runner.finish_grading(out, {"runs": rows}, list(zip(rows, patches)),
                                      {}, {}, {}, out / "assets")
            self.assertEqual([(call.args[2], call.args[3]) for call in grade.call_args_list],
                             [(patches[0], out / "independent/g01"),
                              (patches[2], out / "independent/g02")])
            self.assertEqual([row["independent_directory"] for row in rows],
                             ["independent/g01", "independent/g01", "independent/g02"])
            self.assertEqual([row["independent"]["patch_sha256"] for row in rows], [first, first, second])
            self.assertEqual([row["complete_delivery"] for row in rows], [True, True, False])

    def test_unconfirmed_judge_is_not_an_independent_failure(self):
        self.assertEqual(runner.grading_status({"passed": False, "behavior": "missing_execution"}),
                         "unconfirmed")
        self.assertEqual(runner.grading_status({"passed": False, "build": "timeout"}), "unconfirmed")
        self.assertEqual(runner.grading_status({"passed": False, "behavior": "failed"}), "failed")


if __name__ == "__main__":
    unittest.main()
