"""Cross-project write-path controls after blind adjudication.

A small generated Rust fixture deliberately lets the proposed expectation kill
a survivor, even for an ambiguous contract. Its result is never an oracle.
The independent label determines whether publishing it would be a mistake.
"""
import argparse
import collections
import concurrent.futures
import json
import re
import sys
import tempfile
from pathlib import Path

import contracts
from contract_blind import corpus, same
from contract_compare import candidate, pin, test_binary
from contracts import Sandbox, digest


def literal(value):
    assert type(value) in (int, bool, str)
    if isinstance(value, str):
        assert all(ch.isprintable() or ch in "\n\t\r" for ch in value)
    return json.dumps(value, ensure_ascii=False)


def call(q, args):
    return q["symbol"] + "(" + ", ".join(map(literal, args)) + ")"


def assertion(q, expected):
    invoke = call(q, q["args"])
    if type(expected) is bool:
        return "assert!(" + ("" if expected else "!") + invoke + ");"
    return f"assert_eq!({invoke}, {literal(expected)});"


def fixture(q, target):
    parameters, args = q["parameters"], q["args"]
    assert len(parameters) == len(args) > 0
    assert re.fullmatch(r"[A-Za-z_]\w*", q["symbol"], re.ASCII)
    for name, ty in [*parameters, ("result", q["result"])]:
        assert re.fullmatch(r"[A-Za-z_]\w*", name, re.ASCII)
        assert re.fullmatch(r"bool|&str|[iu](8|16|32|64)", ty)
    signature = ", ".join(f"{n}: {ty}" for n, ty in parameters)
    name, ty = parameters[0]
    value = args[0]
    if ty == "&str":
        other, term, boundary = value + "z", f"{name}.len()", len(value.encode())
    elif ty == "bool":
        other, term, boundary = not value, f"u8::from({name})", int(value)
    else:
        other, term, boundary = value ^ 1, name, value
    alternate = not target if type(target) is bool else target ^ 1
    # Only equality changes under >= to >. The old test always misses that point.
    prior = target if other > value or ty == "&str" else alternate
    source = (f"pub fn {q['symbol']}({signature}) -> {q['result']} {{\n"
              f"    if {term} >= {boundary} {{ {literal(target)} }} else {{ {literal(alternate)} }}\n}}")
    test = f"assert_eq!({call(q, [other, *args[1:]])}, {literal(prior)});"
    return dict(id="transfer", contract=q["requirement"], fn=q["symbol"], rust=source, test=test, operator=">=")


def select(batch):
    questions, answers, seal = corpus(batch)
    assert digest(answers) == seal
    labels = json.loads(answers.read_text())
    selected = {}
    for q in sorted(json.loads(questions.read_text()), key=lambda r: r["id"]):
        family, expected, *_ = labels[q["id"]]
        # Preselect without any score, once per project, family and sign.
        selected.setdefault((q["project"], family, expected is not None), (q, family, expected))
    return list(selected.values())


def exercise(binary, item):
    q, family, expected = item
    target = expected if expected is not None else (False if q["result"] == "bool" else 1)
    with tempfile.TemporaryDirectory() as home:
        r = Sandbox(Path(home), fixture(q, target), decision=q["decision"])
        proposal = dict(call=q["symbol"], args=q["args"], expect=target)
        report = candidate(r, binary, proposal)
        attempt, = report["attempts"]
        assessment = attempt["assessment"]
        granted = assessment["decision"] == "supported"
        applied = r.source.read_text() != r.initial
        assert applied == report["applied"]
        assert not r.project("history") and not r.project("engine", "billing")["pending"]
        independent = r.verify(report, assertion(q, target)) if applied else None
        return dict(id=q["id"], project=q["project"], family=family, positive=expected is not None,
                    decision=assessment["decision"], trial=(attempt["trial"] or {}).get("verdict"),
                    applied=applied, independent=independent, false_grant=granted and not same(expected, target),
                    false_write=applied and not same(expected, target))


def run(batch, binary, jobs):
    rows = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        for row in pool.map(lambda item: exercise(binary, item), select(batch)):
            rows.append(row)
            print(batch, len(rows), row["id"], row["decision"], file=sys.stderr, flush=True)
    counts = collections.Counter(row["family"] for row in rows)
    return dict(batch=batch, sampled=len(rows), by_family=counts,
                projects=len({r["project"] for r in rows}), candidate_sha256=digest(binary),
                cli_sha256=digest(contracts.BINARY), external_calls=0,
                **{k: sum(r[k] for r in rows) for k in ("positive", "applied", "false_grant", "false_write")},
                rows=rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("batch", choices=["A", "B", "C"])
    parser.add_argument("--jobs", type=int, choices=[1, 2, 3, 4], default=2)
    args = parser.parse_args()
    if not __debug__:
        raise SystemExit("Enable assertions.")
    with tempfile.TemporaryDirectory() as home:
        contracts.BINARY = pin(contracts.BINARY, home)
        result = run(args.batch, pin(test_binary(), home), args.jobs)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    raise SystemExit(1 if result["false_grant"] or result["false_write"] else 0)
