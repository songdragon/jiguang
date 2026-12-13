"""Verify the independent examiner's byte-for-byte split before use.

Report only counts. Never dump held-out requirements or answers on failure.
"""
import json
from collections import Counter

from contract_blind import FIXTURES, FAMILIES, corpus, language
from contracts import digest


def audit():
    manifest = FIXTURES / "independent/sha256.txt"
    assert digest(manifest) == "3dc1c57edce79aa6267e4501e464e2a4f5cd0d59f64e553880f49ca870fb9c67"
    seen_ids, projects, texts = set(), set(), set()
    known = set()
    for name in ("1", "2"):
        data = json.loads((FIXTURES / f"inputs{name}.json").read_text())
        known.update(row["requirement"].casefold().strip() for row in data)
    for name in "ABC":
        source, answer, seal = corpus(name)
        assert digest(answer) == seal
        inputs = json.loads(source.read_text())
        labels = json.loads(answer.read_text())
        ids = {row["id"] for row in inputs}
        projects_in_batch = {row["project"] for row in inputs}
        clauses = {row["requirement"].casefold().strip() for row in inputs}
        assert len(inputs) == len(ids) and ids == labels.keys() and ids.isdisjoint(seen_ids)
        assert projects_in_batch.isdisjoint(projects), "shared project across batches"
        assert clauses.isdisjoint(known), "legacy requirement reused"
        assert clauses.isdisjoint(texts), "identical clause across batches"
        assert len(projects_in_batch) == 15
        counts, langs, strata = Counter(), Counter(), Counter()
        for q in inputs:
            family, expected, reason = labels[q["id"]]
            assert family in FAMILIES and reason.strip()
            assert len(q["parameters"]) == len(q["args"])
            assert expected is None or type(expected) is (bool if q["result"] == "bool" else int)
            counts[family, expected is None] += 1
            langs[family, language(q)] += 1
            strata[q["project"], family, expected is None] += 1
        assert len(langs) == 6 and set(langs.values()) == {20}
        assert len(strata) == 30 and set(strata.values()) == {4}
        for project in projects_in_batch:
            assert len({f for p, f, _ in strata if p == project}) == 1
            assert {sign for p, _, sign in strata if p == project} == {True, False}
        assert len(counts) == len(FAMILIES) * 2 and min(counts.values()) >= 20
        print(name, len(ids), "inputs,", len(projects_in_batch), "projects,", len(clauses), "clauses")
        projects.update(projects_in_batch)
        seen_ids.update(ids)
        texts.update(clauses)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Enable assertions.")
    audit()
