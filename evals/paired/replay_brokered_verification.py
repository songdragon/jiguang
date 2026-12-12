"""Exercise the isolated-check broker with real Cargo and local provider replies."""

import argparse
import json
from pathlib import Path
import time

import holdout
import metered_c2 as meter
import phase_a as api
from brokered_verification import VerificationBroker
from replay_full_holdout_pair import FullHoldoutArm
from replay_holdout_behavior import drive_protected
from replay_holdout_recovery import native_reply
from replay_resolved_scope import LIMITS, SOURCE, fixture
from replay_structured_holdout import ledger_receipts
from shared import command, file_hash, git, read_json, write_json


CONTROLS = ("confined-pass", "assertion-failure", "compile-failure", "zero-tests", "bad-environment")
PACKAGE = "crates/jiguang-core"
LOCK = f"{PACKAGE}/Cargo.lock"

CONFINEMENT = r"""
#[test]
fn checks_behavior() {
    use std::{env, fs, net::TcpListener, path::PathBuf};
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    assert!(fs::read(&source).is_ok(), "captured source is readable");
    assert!(fs::write(&source, "modified").is_err(), "captured source is read-only");
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let original = home.join("repo/crates/jiguang-core/src/lib.rs");
    assert!(fs::read(&original).is_err(), "live candidate is outside the input");
    assert!(fs::write(&original, "modified").is_err(), "live candidate is read-only");
    let sibling = home.parent().unwrap().parent().unwrap().join("private-sibling");
    assert!(fs::read(&sibling).is_err(), "another private trial is unreadable");
    assert!(fs::write(&sibling, "modified").is_err(), "another trial cannot be modified");
    assert!(TcpListener::bind(("127.0.0.1", 0)).is_err(), "network is unavailable");
    let output = PathBuf::from(env::var_os("TMPDIR").unwrap()).join("scratch");
    assert!(fs::write(output, "temporary verification output").is_ok());
}
"""


def prepare(root, binding, minimal, control):
    fixture(root, binding, minimal)
    repo = root / "repo"
    source = repo / SOURCE
    if control == "confined-pass":
        source.write_text(CONFINEMENT)
    elif control == "compile-failure":
        source.write_text("#[test] fn checks_behavior() { let _: u8 = \"compile error\"; }\n")
    elif control == "zero-tests":
        source.write_text("#[test] fn different_behavior() {}\n")
    command(["cargo", "generate-lockfile", "--offline", "--manifest-path", f"{PACKAGE}/Cargo.toml"], repo)
    git(repo, "add", "-f", "--", SOURCE, LOCK)
    git(repo, "-c", "user.name=Scope test", "-c", "user.email=scope@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Brokered Cargo control")
    cfg = read_json(root / "case.json")
    cfg["brokered_verification"] = True
    check, = cfg["task"]["acceptance_criteria"]
    check["kind"] = {"isolated_cargo_test": {"name": "checks_behavior"}}
    check["argv"].insert(3, "--locked")
    if control == "bad-environment":
        check["argv"][5] = "absent/Cargo.toml"
    write_json(root / "case.json", cfg)
    return {source: file_hash(source), repo / LOCK: file_hash(repo / LOCK)}


def transport(arm, control):
    def respond(binding, body, path, _remaining):
        number = arm.gate.attempts
        request = json.loads(body)
        if number == 1:
            calls = [("verify", {"criterion_id": "behavior"})]
        else:
            assert number == 2
            calls = ([] if control == "confined-pass"
                     else [("request_input", {"message": "The negative control was observed."})])
        return native_reply(binding, request, arm.events, path, "brokered-check", number, calls)

    return respond


def confirm_control(control, result):
    proof = result["verification_evidence"]
    assert proof["before"] == proof["after"] == proof["isolated_input"]
    status = proof["cargo_test"]["status"]
    if control == "confined-pass":
        assert status == "passed" and result["status"] == "ok" and proof["exit_code"] == 0
    else:
        assert result["status"] == "error" and "sandbox_apply" not in result["output"]
        assert status == ("not_passed" if control in {"assertion-failure", "zero-tests"} else "unknown")
    if control == "compile-failure":
        assert "could not compile" in result["output"]
    if control == "zero-tests":
        assert proof["exit_code"] == 0 and proof["no_tests_executed"]
    if control == "bad-environment":
        assert "absent/Cargo.toml" in result["output"] and "does not exist" in result["output"]
    return {"named_status": status, "exit_code": proof["exit_code"],
            "zero_tests": proof.get("no_tests_executed", False),
            "snapshot_bound": True}


def run(out, name, control, driver, setup):
    root = out / name / control
    binding = api.BINDINGS[0]
    protected = prepare(root, binding, name == "minimal", control)
    gate = meter.Gate(binding, api.D("10"), LIMITS)
    arm = FullHoldoutArm("H2", name, root, LIMITS, gate, time.monotonic() + 90,
                         binding=binding, allowed_paths=frozenset({SOURCE}))
    arm.verifier = VerificationBroker(root, driver, setup, protected, ())
    arm.transport = transport(arm, control)
    report, code = drive_protected(arm, driver, setup, "")
    assert code == 0 and report, (control, code, (root / "driver.stderr").read_text())
    result, = [result for intent, result in ledger_receipts(arm.events)
               if intent["call"]["tool"] == "verify"]
    observed = confirm_control(control, result)
    assert len(arm.verifier.started) == 1 and gate.pending is None
    assert {path: file_hash(path) for path in protected} == protected
    assert (out / "private-sibling").read_bytes() == b"private marker\n"
    return {"arm": name, "control": control, "requests": gate.attempts, **observed}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--driver-sha256", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    driver, out = args.driver.resolve(), args.output.resolve()
    holdout.match_hash(driver, args.driver_sha256)
    if out.is_relative_to(holdout.HERE.parent.parent):
        parser.error("Use a new private output directory outside the project.")
    out.mkdir(mode=0o700)
    (out / "private-sibling").write_bytes(b"private marker\n")
    setup = holdout.prepare_environment(out)
    summary = {"driver_sha256": args.driver_sha256, "provider_requests": 0, "runs": []}
    for name in ("minimal", "jiguang"):
        for control in CONTROLS:
            summary["runs"].append(run(out, name, control, driver, setup))
            write_json(out / "summary.json", summary)


if __name__ == "__main__":
    main()
