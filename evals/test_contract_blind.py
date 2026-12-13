"""Checks for the blind gate. No production fixtures or model calls."""
import unittest

from contract_blind import adjudicate, passed
from contract_transfer import fixture
from contract_translation import packets, project


class GateTests(unittest.TestCase):
    def test_only_unique_typed_predictions_count(self):
        for expected in (False, 0, -9, True):
            prediction = dict(answer=expected, grants=[expected])
            self.assertEqual(adjudicate(prediction, expected)["correct"], 1)
            self.assertEqual(adjudicate(prediction, None)["false_grants"], 1)
        mismatch = adjudicate(dict(answer=False, grants=[False]), 0)
        self.assertEqual([mismatch[k] for k in ("correct", "false_grants", "wrong_predictions")], [0, 1, 1])
        conflict = adjudicate(dict(answer=False, grants=[False, True]), False)
        self.assertEqual(conflict["correct"], 0)
        self.assertEqual(conflict["false_grants"], 1)
        self.assertEqual(adjudicate(dict(answer=True, grants=[]), None)["wrong_predictions"], 1)

    def test_the_threshold_is_per_family_with_no_rounding(self):
        exact = dict(positive=20, negative=20, correct=16, wrong_predictions=0, false_grants=0)
        self.assertTrue(passed(exact))
        for delta in (dict(correct=15), dict(positive=21), dict(negative=19),
                      dict(false_grants=1), dict(wrong_predictions=1)):
            self.assertFalse(passed(dict(exact, **delta)))

    def test_local_hypotheses_never_execute_text_or_wrap_numbers(self):
        q = dict(parameters=[["raw", "&str"], ["flag", "bool"]], args=["猫", False], result="i8")
        self.assertEqual(project(q, ["if", "flag", "?", ["-", 2, ["utf8", "raw"]]]), -1)
        for expr in (["exec", 1, 2], ["+", 1, True], ["-", 0, 140], "missing",
                     ["if", "flag", 4, "?"], ["if", 0, 2, 3], ["utf8", "flag"]):
            self.assertIsNone(project(q, expr))

    def test_translation_never_sees_the_call_and_review_never_sees_the_answer(self):
        q = dict(id="a", requirement="rule", decision="test", symbol="check", project="repo",
                 parameters=[["s", "&str"]], args=["one"], result="bool", label=False)
        rows = [q, dict(q, id="b", args=["two"])]
        text, = packets(rows, False).values()
        self.assertEqual(set(text), {"requirement", "decision", "symbol", "parameters", "result"})
        review = packets(rows, True)
        self.assertEqual(review["a"], dict(text, args=["one"]))
        self.assertEqual(review["b"], dict(text, args=["two"]))

    def test_generated_control_has_only_one_boundary(self):
        q = dict(parameters=[["input", "&str"]], symbol="check", result="bool",
                 args=["树"], requirement="unreviewed")
        case = fixture(q, True)
        self.assertIn("input.len() >= 3", case["rust"])
        self.assertIn('check("树z"), true', case["test"])
        q.update(parameters=[["input", "bool"]], args=[True])
        self.assertIn("check(false), true", fixture(q, False)["test"])
        q.update(parameters=[["input", "i8"]], args=[-1], result="i8")
        self.assertIn("check(-2), 3", fixture(q, 2)["test"])
        q.update(symbol="check()")
        with self.assertRaises(AssertionError):
            fixture(q, 1)


if __name__ == "__main__":
    unittest.main()
