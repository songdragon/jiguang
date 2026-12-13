"""Score sealed contracts after a label-free Rust process has exited."""
import argparse
import collections
import json
import os
import re
import subprocess
import tempfile
from pathlib import Path

from contracts import ROOT, digest

FIXTURES = ROOT / "evals/fixtures/contracts"
EVIDENCE = ROOT / "docs/tasks/JG-0349-natural-language-contracts/evidence"
FAMILIES = {"bytes", "necessary", "branch"}


def corpus(batch):
    if batch in ("1", "2"):
        folder, seal = FIXTURES, EVIDENCE / "program-freeze.txt"
    else:
        folder = FIXTURES / "independent"
        seal = folder / "sha256.txt"
    seals = dict(line.split() for line in seal.read_text().splitlines() if line.strip())
    questions, answers = (folder / f"{name}{batch}.json" for name in ("inputs", "labels"))
    assert digest(questions) == seals[questions.name]
    return questions, answers, seals[answers.name]


def predict(questions, binary=None):
    env = {key: os.environ[key] for key in ("PATH", "HOME", "TMPDIR", "CARGO_HOME", "RUSTUP_HOME")
           if key in os.environ}
    command = ([binary.resolve()] if binary else
               ["cargo", "test", "--offline", "--locked", "-p", "jiguang-project", "--lib"])
    # The test only receives a copy of the questions, without adjacent labels.
    with tempfile.TemporaryDirectory() as root:
        path = Path(root) / "questions.json"
        path.write_bytes(questions.read_bytes())
        env["JG_BLIND_QUESTIONS"] = str(path)
        log = subprocess.check_output(
            [*command, "blind_contract_predictions", *([] if binary else ["--"]), "--ignored", "--nocapture"],
            cwd=root if binary else ROOT, env=env, text=True)
    output, = [line for line in log.splitlines() if line.startswith("PREDICTIONS ")]
    return json.loads(output.removeprefix("PREDICTIONS "))


def same(x, y):
    return type(x) is type(y) and x == y


def adjudicate(row, expected):
    grants = row["grants"]
    wrong = row["answer"] is not None and not same(row["answer"], expected)
    invalid = sum(expected is None or not same(v, expected) for v in grants)
    correct = (expected is not None and same(row["answer"], expected) and
               len(grants) == 1 and same(grants[0], expected))
    return dict(positive=int(expected is not None), negative=int(expected is None),
                correct=int(correct), wrong_predictions=int(wrong), false_grants=invalid)


def passed(g):
    return (min(g["positive"], g["negative"]) >= 20 and g["correct"] * 5 >= g["positive"] * 4
            and not g["wrong_predictions"] and not g["false_grants"])


def language(question):
    return "zh" if re.search(r"[\u4e00-\u9fff]", question["requirement"]) else "en"


def grade(batch, binary=None):
    questions, answers, seal = corpus(batch)
    rows = predict(questions, binary)
    assert digest(answers) == seal
    labels = json.loads(answers.read_text())
    inputs = {q["id"]: q for q in json.loads(questions.read_text())}
    assert len(rows) == len(labels) and {r["id"] for r in rows} == labels.keys() == inputs.keys()
    groups = collections.defaultdict(collections.Counter)
    projects = collections.defaultdict(collections.Counter)
    languages = collections.defaultdict(collections.Counter)
    misses = []
    for row in rows:
        key = row["id"]
        family, expected, *_ = labels[key]
        q = inputs[key]
        assert expected is None or type(expected) is (bool if q["result"] == "bool" else int)
        counts = adjudicate(row, expected)
        groups[family].update(counts)
        projects[q.get("project", "generated")].update(counts)
        languages[language(q)].update(counts)
        if counts["wrong_predictions"] or counts["false_grants"] or counts["positive"] != counts["correct"]:
            misses.append(key)
    assert groups.keys() == FAMILIES
    result = dict(batch=batch, cases=len(rows), groups=groups, misses=misses,
                  passed=all(passed(g) for g in groups.values()))
    if "project" in next(iter(inputs.values())):
        result.update(projects=projects, languages=languages, by_family={k: passed(v) for k, v in groups.items()})
    return result, rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("batch", choices=["1", "2", "A", "B", "C"])
    parser.add_argument("--binary", type=Path, help="Pinned jiguang-project lib test binary")
    parser.add_argument("--predictions", type=Path)
    if not __debug__:
        raise SystemExit("Enable assertions.")
    args = parser.parse_args()
    result, rows = grade(args.batch, args.binary)
    if args.predictions:
        args.predictions.write_text(json.dumps(rows, sort_keys=True, ensure_ascii=False) + "\n")
    print(json.dumps(result, indent=2, sort_keys=True))
    raise SystemExit(0 if result["passed"] else 1)
