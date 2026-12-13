"""Offline JG-0348 acceptance. Only frozen JSON proposals and local Fake, never provider keys."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target/debug/jiguang"
FROZEN = ROOT / "docs/tasks/JG-0347-live-strengthen/evidence"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class Sandbox:
    def __init__(self, directory, case, decision="Check the registered behavior"):
        self.root = directory / "repo"
        self.root.mkdir()
        self.home = directory
        self.env = {k: os.environ[k] for k in ("PATH", "HOME", "USER", "TMPDIR", "LANG",
                                               "CARGO_HOME", "RUSTUP_HOME") if k in os.environ}
        self.env.update(JIGUANG_DATA_DIR=str(directory / "state"), CARGO_NET_OFFLINE="true")
        self.command("git", "init", "--template=", "-q")
        self.behavior = case["id"]
        if "git" in case:
            archive = directory / "fixture.tar"
            self.command("git", "-C", ROOT, "archive", case["git"], "-o", archive)
            self.command("tar", "-xf", archive)
            self.source = self.root / "crates/jiguang-project/src/catalog.rs"
            spec = self.root / case["catalog"]
        else:
            (self.root / "src").mkdir()
            (self.root / "Cargo.toml").write_text("[package]\nname='demo'\nversion='0.1.0'\nedition='2021'\n")
            (self.root / "Cargo.lock").write_text("version=4\n[[package]]\nname='demo'\nversion='0.1.0'\n")
            self.source = self.root / "src/lib.rs"
            self.source.write_text(case["rust"] + "\n#[test]\nfn edge() {\n    " + case["test"] + "\n}\n")
            behavior = dict(id=self.behavior, requirement=case["contract"], decision=decision,
                            paths=["src/lib.rs"], cargo_test="edge",
                            argv="cargo test --offline --locked -p demo --lib edge -- --exact".split())
            spec = directory / "project.json"
            spec.write_text(json.dumps(dict(version=1, objective="Offline contract replay", behaviors=[behavior])))
        self.initial = self.source.read_text()
        self.project("register", spec)
        self.project("coverage", self.behavior)
        plan = self.project("mutate", self.behavior, "--symbol", case["fn"])
        self.site, = [s for s in plan["sites"] if s["before"] == case["operator"]]
        self.args = [self.behavior, self.site["id"]]
        attempt = self.project("mutate", self.behavior, "--run", self.site["id"], status=1)
        assert attempt["results"][self.site["id"]]["verdict"] == "survived", attempt

    def command(self, *args, status=0):
        proc = subprocess.run(args, cwd=self.root, env=self.env, capture_output=True, text=True, timeout=300)
        assert proc.returncode == status, (args, proc.returncode, proc.stdout[-3500:], proc.stderr[-1200:])
        return proc.stdout

    def project(self, *args, status=0):
        result = self.command(BINARY, "project", *args, status=status)
        return json.loads(result) if result.lstrip().startswith(("{", "[")) else result

    def fake(self, proposal, status=1, apply=True):
        script = self.home / "script.json"
        script.write_text(json.dumps([dict(action="finish", message=json.dumps(proposal))]))
        self.project("engine", "enable", "--fake-script", script)
        result = self.project("strengthen", *self.args, "--attempts", "1",
                              *(["--apply"] if apply else []), status=status)
        assert not self.project("history") and not self.project("engine", "billing")["pending"]
        assert result["applied"] == (apply and status == 0)
        if status:
            assert not result["eligible_to_apply"] and result["insertion"] is None
        if not result["applied"]:
            assert self.source.read_text() == self.initial
        return result

    def verify(self, report, expected):
        # Independent rustc runs, no Jiguang coverage or verdicts as oracle.
        assert report["applied"] and report["eligible_to_apply"]
        assert Path(report["recovery"]).read_text() == self.initial
        changed = self.source.read_text()
        assert changed == self.initial[:-2] + "    " + expected + "\n}\n", changed
        lines = changed.splitlines(keepends=True)
        index, start = self.site["line"] - 1, self.site["column"] - 1
        line = lines[index]
        end = start + len(self.site["before"])
        assert line[start:end] == self.site["before"]
        lines[index] = line[:start] + self.site["after"] + line[end:]
        alternate = "".join(lines)
        for index, text in enumerate([changed, alternate, changed]):
            src = self.home / "independent.rs"
            src.write_text(text)
            out = self.home / "independent"
            self.command("rustc", "--edition=2021", "--test", src, "-o", out)
            log = self.command(out, "edge", "--exact", status=101 if index == 1 else 0)
            assert ("1 failed" if index == 1 else "1 passed") in log, log
            if index == 1:
                assert f"independent.rs:{len(changed.splitlines())-1}:" in log, log
        return ["passed", "new_assertion_failed", "passed"]


def replay(r, record):
    proposal = record["attempts"][0]["proposal"]
    out = r.fake(proposal)
    attempts = out["attempts"]
    if attempts:
        assert attempts[0]["proposal"] == proposal
    else:
        assert out["contract"]["proof"]["equivalent"] and not proposal
    observed = attempts[0]["trial"] if attempts else None
    if proposal and "fixture" not in proposal:
        assert observed and observed["verdict"] == "killed", out
    if "fixture" in proposal:
        assert observed is None and out["decision"] == "suggestion"
    return dict(case=r.behavior, model=record["model"], historical_accepted=record["admitted"],
                fake_attempts=len(attempts), decision=out["decision"],
                derivation=((attempts[0]["assessment"] or {}).get("derivation") if attempts else None),
                trial=observed and observed["verdict"], applied=out["applied"])


def zero_control(r, run=None):
    run = run or r.fake
    control = json.loads((FROZEN / "offline-control.json").read_text())
    proposal = control["proposal"]
    weak = run(proposal)
    assert weak["decision"] == "suggestion" and weak["attempts"][0]["trial"] is None
    plan = r.project("contracts", *r.args)["contract"]
    assert plan["proof"]["differences"] == [0] and not plan["proof"]["equivalent"]
    fact, = [f for f in plan["facts"] if f["rule"] == "exclude_zero"]
    confirmed = r.project("contracts", *r.args, "--confirm", fact["id"])["contract"]
    proof = confirmed["proof"]
    assert proof["equivalent"] and proof["checked"] == 256
    check = r.project("contracts", *r.args, "--check", json.dumps(proposal))["assessment"]
    assert check["decision"] == "rejected" and check["input"] == "outside"
    early = run(proposal)
    assert early["decision"] == "equivalent" and not early["attempts"]
    revoked = r.project("contracts", *r.args, "--revoke", fact["id"])["contract"]
    assert not revoked["proof"]["equivalent"]
    return dict(historical=control["trial"]["verdict"], unconfirmed=weak["decision"],
                confirmed=check, preflight=early["decision"], proof=proof, applied=False)


def after_confirmation(r, records):
    """Separate experiment. Explicitly endorse the whole displayed rule, never the model answer."""
    view = r.project("contracts", *r.args)["contract"]
    fact, = [f for f in view["facts"] if f["authority"] == "candidate"]
    wanted = {"label": {"at_most_utf8_bytes": 8}, "dispatch": {"only_if_true": 0}}
    assert fact["rule"] == wanted[r.behavior] and fact["source"] == "requirement"
    r.project("contracts", *r.args, "--confirm", fact["id"])
    proposals = [x["attempts"][0]["proposal"] for x in records if x["name"] == r.behavior]
    for proposal in proposals:
        result = r.project("contracts", *r.args, "--check", json.dumps(proposal))
        assert result["assessment"]["decision"] == "supported"
    expected = {"label": 'assert!(fits("abcdefgh"));', "dispatch": "assert!(!ready(false, 3, 3));"}
    out = r.fake(proposals[0], status=0)
    return dict(rule=fact["rule"], supported=len(proposals), independent=r.verify(out, expected[r.behavior]))


def controls(cases):
    zero = dict(cases["change"], id="parse", fn="parse_change",
                rust="pub fn parse_change(x: i8) -> Result<(), ()> {\n    if x >= 0 { Err(()) } else { Ok(()) }\n}",
                test="assert!(parse_change(-1).is_ok());",
                contract='Acceptance: parse_change(0) == "err"')
    # Zero is intentionally defined in these separate controls.
    positive = [(dict(cases["shipping"], contract="Acceptance: free_delivery(5000, 0) == true"),
                 [5000, 0], True, "assert!(free_delivery(5000, 0));"),
                (zero, [0], "err", "assert!(parse_change(0).is_err());"),
                (dict(cases["change"], contract="验收例：increase(0) == true"),
                 [0], True, "assert!(increase(0));")]
    result = {}
    for case, args, expect, expected in positive:
        print("positive", case["id"], file=sys.stderr, flush=True)
        with tempfile.TemporaryDirectory() as root:
            r = Sandbox(Path(root), case)
            proposal = dict(call=case["fn"], args=args, expect=expect)
            preview = r.fake(proposal, status=0, apply=False)
            assert preview["eligible_to_apply"] and not preview["applied"]
            out = r.fake(proposal, status=0)
            result[case["id"]] = dict(assertion=expected, independent=r.verify(out, expected))
    with tempfile.TemporaryDirectory() as root:
        r = Sandbox(Path(root), dict(cases["change"], contract="Acceptance: increase(0) == false"))
        wrong = r.fake(dict(call="increase", args=[0], expect=True))
        assert wrong["decision"] == "rejected" and wrong["attempts"][0]["trial"] is None
        defect = r.fake(dict(call="increase", args=[0], expect=False))
        assert defect["decision"] == "possible_defect" and not defect["attempts"][0]["trial"]["baseline"]
        result["opposite"] = dict(wrong_expectation=wrong["decision"], original=defect["decision"])
    return result


def main():
    cases = {c["id"]: c for c in json.loads((FROZEN / "cases.json").read_text())["cases"]}
    records = json.loads((FROZEN / "paired.json").read_text())["results"]
    result = dict(binary_sha256=digest(BINARY), frozen={f.name: digest(f) for f in sorted(FROZEN.glob("*.json"))},
                  history=[], after_confirmation={}, external_requests=0)
    for name, case in cases.items():
        print("replay", name, file=sys.stderr, flush=True)
        with tempfile.TemporaryDirectory() as root:
            r = Sandbox(Path(root), case)
            for record in records:
                if record["name"] == name:
                    result["history"].append(replay(r, record))
            if name in ("label", "dispatch"):
                result["after_confirmation"][name] = after_confirmation(r, records)
            if name == "change":
                result["offline_control"] = zero_control(r)
    assert len(result["history"]) == len(records) == 18
    for row in result["history"]:
        if row["case"] in ("pairs", "parity"):
            assert row["decision"] == "equivalent" and not row["fake_attempts"]
        elif row["case"] == "change":
            assert row["decision"] == "abstained"
        else:
            assert row["decision"] == "suggestion"
        assert not row["applied"]
    result["controls"] = controls(cases)
    assert digest(BINARY) == result["binary_sha256"]
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Enable assertions.")
    main()
