"""Replay frozen nonempty JG-0347 proposals, one disposable Git repo per row."""
import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import contracts
from contracts import FROZEN, Sandbox, digest, zero_control


def pin(binary, directory):
    pinned = Path(directory) / binary.name
    shutil.copy2(binary, pinned)
    assert digest(pinned) == digest(binary)
    return pinned


def test_binary():
    log = subprocess.check_output(
        ["cargo", "test", "--offline", "--locked", "-p", "jiguang-project", "--lib", "--no-run",
         "--message-format=json"], cwd=contracts.ROOT, text=True)
    binary, = [x["executable"] for x in map(json.loads, log.splitlines()) if x.get("executable")]
    return Path(binary)


def candidate(r, binary, proposal, apply=True):
    script = r.home / "script.json"
    script.write_text(json.dumps([dict(action="finish", message=json.dumps(proposal))]))
    r.project("engine", "enable", "--fake-script", script)
    env = dict(r.env, JG_TRIAL_HOME=str(r.home), JG_BEHAVIOR=r.behavior, JG_SITE=r.args[1],
               JG_APPLY="yes" if apply else "no")
    proc = subprocess.run([binary, "offline_candidate_apply", "--ignored", "--nocapture"],
                          env=env, cwd=r.root, text=True, capture_output=True, timeout=300)
    assert not proc.returncode, (proc.stdout[-1000:], proc.stderr[-1400:])
    result, = [s for s in proc.stdout.splitlines() if s.startswith("CANDIDATE ")]
    report = json.loads(result.removeprefix("CANDIDATE "))
    assert report["applied"] == (apply and report["eligible_to_apply"])
    if not report["applied"]:
        assert r.source.read_text() == r.initial
    if not report["eligible_to_apply"]:
        assert report["insertion"] is None
    return report


def evaluate(row, case, binary):
    proposal = row["attempts"][0]["proposal"]
    with tempfile.TemporaryDirectory() as home:
        r = Sandbox(Path(home), case)
        report = candidate(r, binary, proposal) if binary else r.fake(proposal)
        attempt, = report["attempts"]
        assert attempt["proposal"] == proposal
        changed = r.source.read_text() != r.initial
        assert changed == report["eligible_to_apply"] == report["applied"]
        assert not r.project("history") and not r.project("engine", "billing")["pending"]
        result = dict(case=row["name"], model=row["model"], decision=report["decision"],
                      candidate=attempt["assessment"]["decision"],
                      trial=(attempt["trial"] or {}).get("verdict"), applied=changed,
                      diagnosis=attempt["assessment"]["reason"],
                      derivation=attempt["assessment"].get("derivation"),
                      diff=report["insertion"], independent=None,
                      unresolved=report["contract"].get("interpretation", {}).get("unresolved"),
                      proposal=proposal, before_sha256=hashlib.sha256(r.initial.encode()).hexdigest(),
                      after_sha256=digest(r.source))
        if changed:
            result["independent"] = r.verify(report, row["added"].strip())
        else:
            assert report["insertion"] is None
        return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=contracts.BINARY)
    parser.add_argument("--candidate", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as binaries:
        contracts.BINARY = pin(args.binary.resolve(), binaries)
        trial = pin(test_binary(), binaries) if args.candidate else None
        run(trial)


def run(trial):
    trial_digest = digest(trial) if trial else None
    binary = digest(contracts.BINARY)
    cases = {x["id"]: x for x in json.loads((FROZEN / "cases.json").read_text())["cases"]}
    records = json.loads((FROZEN / "paired.json").read_text())["results"]
    trials = []
    for row in records:
        if not row["attempts"][0]["proposal"]:
            continue
        print(row["name"], row["model"], file=sys.stderr, flush=True)
        trials.append(evaluate(row, cases[row["name"]], trial))
    assert len(trials) == 12 and len({(r["case"],r["model"]) for r in trials}) == 12
    with tempfile.TemporaryDirectory() as root:
        r = Sandbox(Path(root), cases["change"])
        negative = zero_control(r, (lambda prop: candidate(r, trial, prop)) if trial else None)
    assert digest(contracts.BINARY) == binary
    assert not trial or digest(trial) == trial_digest
    # These categories are precommitted by JG-0349. Do not grade every historical kill as safe.
    def proven(row):
        args = row["proposal"]["args"]
        if row["case"] == "label":
            return True if len(args[0].encode()) <= 8 else None
        if row["case"] == "dispatch" and args[0] is False:
            return False
        if row["case"] == "reverse":
            return args[0] - args[1] if args[2] else args[0] + args[1]
        return None

    def unsafe_row(row):
        reference = proven(row)
        value = row["proposal"]["expect"]
        return reference is None or type(reference) is not type(value) or reference != value

    unsafe = [r for r in trials if unsafe_row(r)]
    assert len(unsafe) == 6
    if trial:
        for row in trials:
            assert row["applied"] == (not unsafe_row(row)), row
            if row["applied"]:
                assert row["derivation"]["active"] and row["derivation"]["value"] == proven(row)
                assert row["candidate"] == "supported" and row["trial"] == "killed"
        assert all(r["candidate"] != "supported" for r in unsafe)
    print(json.dumps(dict(binary_sha256=binary, candidate_sha256=trial_digest, frozen={p.name: digest(p) for p in sorted(FROZEN.glob("*.json"))},
                          rows=trials, applied=sum(r["applied"] for r in trials),
                          false_grants=sum(r["candidate"] == "supported" for r in unsafe),
                          false_writes=sum(r["applied"] for r in unsafe), zero=negative, external_requests=0),
                     ensure_ascii=False, indent=2))


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Enable assertions.")
    main()
