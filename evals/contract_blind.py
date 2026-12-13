"""Score independent JSON oracles only after the Rust process has exited."""
import argparse
import json
import os
import subprocess
from pathlib import Path

from contracts import ROOT, digest

FIXTURES = ROOT / "evals/fixtures/contracts"
SEAL = ROOT / "docs/tasks/JG-0349-natural-language-contracts/evidence/program-freeze.txt"


def predict(questions):
    env = {key: os.environ[key] for key in ("PATH", "HOME", "TMPDIR", "CARGO_HOME", "RUSTUP_HOME")
           if key in os.environ}
    env["JG_BLIND_QUESTIONS"] = str(questions)
    log = subprocess.check_output(
        ["cargo", "test", "--offline", "--locked", "-p", "jiguang-project", "--lib",
         "blind_contract_predictions", "--", "--ignored", "--nocapture"],
        cwd=ROOT, env=env, text=True)
    output, = [line for line in log.splitlines() if line.startswith("PREDICTIONS ")]
    return json.loads(output.removeprefix("PREDICTIONS "))


def same(x, y):
    return type(x) is type(y) and x == y


def score(batch):
    seals = dict(line.split() for line in SEAL.read_text().splitlines())
    questions, answers = [FIXTURES / f"{name}{batch}.json" for name in ("inputs", "labels")]
    assert digest(questions) == seals[questions.name]
    rows = predict(questions)
    assert digest(answers) == seals[answers.name]
    labels = json.loads(answers.read_text())
    assert len(rows) == len(labels) and {r["id"] for r in rows} == labels.keys()
    groups, misses = {}, []
    for row in rows:
        family, expected = labels[row["id"]]
        group = groups.setdefault(family, dict(positive=0, negative=0, correct=0,
                                               wrong_predictions=0, false_grants=0))
        group["positive" if expected is not None else "negative"] += 1
        group["wrong_predictions"] += row["answer"] is not None and not same(row["answer"], expected)
        group["false_grants"] += sum(not same(x, expected) for x in row["grants"])
        if expected is not None and len(row["grants"]) == 1 and same(row["grants"][0], expected):
            group["correct"] += 1
        elif expected is not None or row["answer"] is not None or row["grants"]:
            misses.append(row["id"])
    ok = len(groups) == 3 and all(min(g["positive"], g["negative"]) >= 20
                                 and g["correct"] * 5 >= g["positive"] * 4
                                 and not g["wrong_predictions"] and not g["false_grants"]
                                 for g in groups.values())
    print(json.dumps(dict(batch=batch, cases=len(rows), groups=groups, misses=misses, passed=ok),
                     indent=2, sort_keys=True))
    return ok


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("batch")
    if not __debug__:
        raise SystemExit("Enable assertions.")
    raise SystemExit(0 if score(parser.parse_args().batch) else 1)
