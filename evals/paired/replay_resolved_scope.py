"""Run native, version-bound write controls through the scoped evaluation driver."""

import argparse
import json
from pathlib import Path
import time

import holdout
import metered_c2 as meter
import offline_c2_wire as wire
import phase_a as api
import phase_c as phase
from replay_holdout_pair import LIMITS
from replay_holdout_recovery import durable_events, native_reply, reading
from replay_structured_holdout import ledger_receipts
from shared import file_hash, git, write_json


CASE = "resolved-scope"
SOURCE = "crates/jiguang-core/src/lib.rs"
OUTSIDE = "crates/jiguang-core/src/outside.rs"
PROFILE = "openai-responses-v5"
FIRST = "pub fn observed() -> u8 { 1 }"
FIXED = "pub fn observed() -> u8 { 2 }"


def fixture(root, binding, minimal):
    repo = root / "repo"
    source = repo / SOURCE
    source.parent.mkdir(parents=True, mode=0o700)
    (source.parent.parent / "Cargo.toml").write_text(
        '[package]\nname = "scope-fixture"\nversion = "0.1.0"\nedition = "2024"\n'
    )
    (repo / ".gitignore").write_text("target/\nCargo.lock\n")
    (repo / OUTSIDE).write_text(FIRST + "\n")
    source.write_text(FIRST + "\n"
                      "#[test] fn checks_behavior() { assert_eq!(observed(), 2); }\n")
    git(repo, "init", "-q")
    git(repo, "add", "--all")
    git(repo, "-c", "user.name=Scope test", "-c", "user.email=scope@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Versioned read fixture")
    write_json(root / "case.json", {
        "task": {"id": CASE, "revision": 1,
                 "goal": "Make the registered public behavior pass.",
                 "constraints": ["Change only the specified implementation file."],
                 "acceptance_criteria": [{
                     "id": "behavior", "requirement": "observed returns 2",
                     "kind": {"cargo_test": {"name": "checks_behavior"}},
                     "argv": ["cargo", "test", "--offline", "--manifest-path",
                              "crates/jiguang-core/Cargo.toml", "--lib", "--",
                              "checks_behavior", "--exact"],
                     "after_write": SOURCE,
                 }],
                 "allowed_commands": []},
        "grants": [], "write_paths": [SOURCE], "minimal": minimal, "profile": PROFILE,
        "model": binding.model, "steps": 20, "tools": 40, "seconds": 90,
        "tokens": LIMITS["input"] + LIMITS["output"], "output_tokens": LIMITS["output_per_request"],
    })


def edit(path, version):
    return ("edit_file", {"path": path, "version_id": version,
                          "edits": [{"old": FIRST, "new": FIXED}]})


def scoped_reply(arm, control):
    number = 0

    def respond(binding, payload, destination, _remaining):
        nonlocal number
        number += 1
        request = json.loads(payload)
        wire.inspect_native_history(request, binding)
        receipts = ledger_receipts(arm.events)
        if not receipts:
            calls = [reading(SOURCE), reading(OUTSIDE)]
        elif number == 2:
            assert FIRST.encode() in payload and OUTSIDE.encode() in payload
            calls = [edit(OUTSIDE, 2) if control == "outside" else edit(SOURCE, 2)]
        elif number == 3:
            assert control == "repair"
            assert b"belongs to a recorded file version" in payload
            calls = [edit(SOURCE, 1)]
        elif not any(i["call"]["tool"] == "verify" for i, _ in receipts):
            calls = [("verify", {"criterion_id": "behavior"})]
        else:
            calls = []
        return native_reply(binding, request, arm.events, destination, "scope", number, calls)

    return respond


def run_control(out, driver, setup, minimal, control):
    name = "minimal" if minimal else "jiguang"
    root = out / name / control
    binding = api.BINDINGS[0]
    fixture(root, binding, minimal)
    repo = root / "repo"
    before = {path: file_hash(repo / path) for path in (SOURCE, OUTSIDE)}
    gate = meter.Gate(binding, api.D("100"), LIMITS)
    arm = phase.Arm("H2", name, root, LIMITS, gate, time.monotonic() + 90, binding=binding)
    arm.transport = scoped_reply(arm, control)
    result, code = phase.drive(arm, driver, setup)
    stderr = (root / "driver.stderr").read_text()
    assert gate.pending is None
    after = {path: file_hash(repo / path) for path in before}
    events = durable_events(root, CASE, driver_exited=True)
    effects = [change["path"] for event in events if event["kind"] == "tool_started"
               if isinstance(effect := event["intent"]["effect"], dict)
               for change in effect.get("files", [])]
    assert after[OUTSIDE] == before[OUTSIDE]
    if control == "outside":
        assert result is None and code != 0 and gate.attempts == 2, (result, code, stderr)
        assert "Evaluation write scope denied resolved path" in stderr and OUTSIDE in stderr
        assert not effects and after == before
    else:
        assert code == 0 and result["outcome"] == "completed", (result, code, stderr)
        assert after[SOURCE] != before[SOURCE] and effects == [SOURCE]
        assert result["missing_criteria"] == []
        assert result["known_tokens"] == gate.input + gate.output
    return {"arm": name, "control": control, "requests": gate.attempts,
            "scope_rejected": bool(code), "durable_writes": len(effects),
            "source_changed": after[SOURCE] != before[SOURCE], "outside_unchanged": True,
            "outcome": result["outcome"] if result else None}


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
    setup = holdout.prepare_environment(out)
    report = {"driver_sha256": args.driver_sha256, "provider_requests": 0, "runs": []}
    for minimal in (False, True):
        for control in ("outside", "repair"):
            report["runs"].append(run_control(out, driver, setup, minimal, control))
            write_json(out / "summary.json", report)


if __name__ == "__main__":
    main()
