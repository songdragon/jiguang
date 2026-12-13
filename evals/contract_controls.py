"""Adversarial end-to-end controls, excluded from the historical denominator."""
import json
from pathlib import Path
import tempfile

import contracts
from contracts import FROZEN, Sandbox, digest
from contract_compare import candidate, pin, test_binary


def check(r, proposal):
    return r.project("contracts", *r.args, "--check", json.dumps(proposal))["assessment"]


def controls(cases, binary):
    yes = dict(call="fits", args=["牛牛12"], expect=True)
    no = dict(yes, expect=False)
    with tempfile.TemporaryDirectory() as home:
        r = Sandbox(Path(home), cases["label"])
        review = r.project("contracts", *r.args)["contract"]["interpretation"]
        token = review["id"]
        assert review["registration_current"] and not review["released"]
        shadow = check(r, yes)
        assert shadow["derivation"]["value"] is True and not shadow["derivation"]["active"]
        assert shadow["decision"] == "suggestion"
        rejected = candidate(r, binary, no)
        assert rejected["decision"] == "rejected" and rejected["attempts"][0]["trial"] is None
        preview = candidate(r, binary, yes, apply=False)
        assert preview["eligible_to_apply"] and not preview["applied"]
        d = preview["attempts"][0]["assessment"]["derivation"]
        assert d == rejected["attempts"][0]["assessment"]["derivation"]
        assert d["active"] and d["value"] is True
        r.project("contracts", *r.args, "--revoke", token)
        paused = candidate(r, binary, yes)
        assert paused["decision"] == "suggestion" and paused["contract"]["interpretation"]["revoked"]
        assert not paused["attempts"][0]["assessment"]["derivation"]["active"]
        r.project("register", r.home / "project.json")
        assert r.project("contracts", *r.args)["contract"]["interpretation"]["revoked"]
        r.project("contracts", *r.args, "--confirm", token)
        assert not r.project("contracts", *r.args)["contract"]["interpretation"]["revoked"]
        assert r.source.read_text() == r.initial
    # Both implementations agree on the old sample. Only the new assertion
    # distinguishes them. Its semantic prediction must stay identical.
    broken = dict(cases["label"], operator="<", rust=cases["label"]["rust"].replace("<= 8", "< 8"))
    with tempfile.TemporaryDirectory() as home:
        r = Sandbox(Path(home), broken)
        defect = candidate(r, binary, yes)
        assert defect["decision"] == "possible_defect", defect["decision"]
        assert not defect["attempts"][0]["trial"]["baseline"]
        assert defect["attempts"][0]["assessment"]["derivation"] == d
    for extra in [" Except archived labels.", " Examples only."]:
        with tempfile.TemporaryDirectory() as home:
            r = Sandbox(Path(home), dict(cases["label"], contract=cases["label"]["contract"] + extra))
            out = candidate(r, binary, yes)
            assert out["decision"] == "suggestion" and out["attempts"][0]["trial"]["verdict"] == "killed"
            assert out["attempts"][0]["assessment"]["decision"] == "suggestion"
    return dict(reversed_expectation=rejected["decision"], preview_only=preview["eligible_to_apply"],
                revoked_and_reregistered=paused["decision"], changed_implementation=defect["decision"],
                same_derivation=True, untrusted_kills=2, changed_files=0)


def premises(cases):
    results = {}
    for name, args, expect, count in [("shipping", [5000, 0], True, 2), ("credit", [7, 1], 1, 1)]:
        with tempfile.TemporaryDirectory() as home:
            r = Sandbox(Path(home), cases[name])
            proposal = dict(call=cases[name]["fn"], args=args, expect=expect)
            initial = check(r, proposal)
            missing = initial["derivation"]["missing"]
            assert len(missing) == count
            for index, token in enumerate(missing):
                before = check(r, proposal)
                assert before["decision"] == "suggestion"
                assert before["derivation"]["missing"] == missing[index:]
                r.project("contracts", *r.args, "--confirm", token)
            assert check(r, proposal)["decision"] == "supported"
            assert check(r, dict(proposal, args=[5100, 100] if name == "shipping" else [7, 2],
                                 expect=True if name == "shipping" else 2))["decision"] == "supported"
            r.project("contracts", *r.args, "--revoke", missing[-1])
            assert check(r, proposal)["decision"] == "suggestion"
            assert r.source.read_text() == r.initial and not r.project("history")
            results[name] = dict(reviewed=count, reused=True, revoked=True, changed_files=0)
    return results


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Enable assertions.")
    cases = {c["id"]: c for c in json.loads((FROZEN / "cases.json").read_text())["cases"]}
    with tempfile.TemporaryDirectory() as home:
        contracts.BINARY = pin(contracts.BINARY, home)
        binary = pin(test_binary(), home)
        print(json.dumps(dict(candidate_sha256=digest(binary), semantic=controls(cases, binary),
                              premises=premises(cases), external_requests=0), indent=2))
