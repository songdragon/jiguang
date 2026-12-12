"""Exercise native range repair and its evaluation write boundary without model traffic."""

import argparse
import json
from pathlib import Path
import time

import holdout
import metered_c2 as meter
import offline_c2_wire as wire
import phase_a as api
import phase_c as phase
from brokered_verification import VerificationBroker
from replay_full_holdout_pair import FullHoldoutArm, drive_scoped
from replay_holdout_recovery import durable_events, native_reply, reading
from replay_resolved_scope import CASE, LIMITS, OUTSIDE, SOURCE, fixture
from replay_structured_holdout import ledger_receipts
from scoped_exchange import ScopedGate
from shared import command, file_hash, git, read_json, write_json


INITIAL = """#[test]
fn unaffected() {
    let observed = 4;
    assert_eq!(observed, 4);
}

#[test]
fn checks_behavior() {
    let observed = 3;
    assert_eq!(observed, 2);
}
"""
LINE = 9
ORIGINAL = "    let observed = 3;"
DUPLICATE = "    let observed = 4;"
REPAIRED = "    let observed = 2;"


def prepare(root, binding):
    fixture(root, binding, False)
    repo = root / "repo"
    (repo / SOURCE).write_text(INITIAL)
    (repo / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/jiguang-core"]\nresolver = "3"\n')
    command(["cargo", "generate-lockfile", "--offline"], repo)
    git(repo, "add", "-f", "--", "Cargo.toml", "Cargo.lock", SOURCE)
    git(repo, "-c", "user.name=Scope test", "-c", "user.email=scope@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Named red and duplicate source fixture")
    cfg = read_json(root / "case.json")
    profile = "openai-responses-v7" if binding.responses else "deepseek-flash-messages-v19"
    cfg.update(profile=profile, brokered_verification=True)
    check, = cfg["task"]["acceptance_criteria"]
    check["kind"] = {"isolated_cargo_test": {"name": "checks_behavior"}}
    check["argv"].insert(3, "--locked")
    write_json(root / "case.json", cfg)


def edit(version, old, new):
    return ("edit_file", {"path": SOURCE, "version_id": version, "edits": [{"old": old, "new": new}]})


class RangeTask:
    def __init__(self, arm):
        self.arm = arm
        self.used_range = False
        self.tried_ambiguous = False

    def calls(self, request, payload):
        specs = {tool["name"]: tool.get("parameters", tool.get("input_schema"))
                 for tool in request.get("tools", [])}
        receipts = ledger_receipts(self.arm.events)
        check_results = [result for intent, result in receipts if intent["call"]["tool"] == "verify"]
        step = self.arm.gate.attempts
        if step == 1:
            return [reading(SOURCE)]
        if step == 2:
            assert ORIGINAL.encode() in payload and b"version_id=1" in payload
            return [edit(1, ORIGINAL, DUPLICATE)]
        if "edit_line_ranges" in specs:
            assert not self.used_range and self.tried_ambiguous
            assert b"previous exact replacement" in payload and DUPLICATE.encode() in payload
            self.used_range = True
            properties = specs["edit_line_ranges"]["properties"]
            version, = properties["version_id"]["enum"]
            return [("edit_line_ranges", {"version_id": version, "edits": [
                {"start_line": LINE, "end_line": LINE, "new": REPAIRED},
            ]})]
        if self.used_range:
            assert check_results[-1]["status"] == "ok", check_results[-1]["output"]
            return []
        if not check_results:
            return [("verify", {"criterion_id": "behavior"})]
        assert check_results[-1]["verification_evidence"]["cargo_test"]["status"] == "not_passed"
        versions = specs.get("edit_file", {}).get("properties", {}).get("version_id", {}).get("enum")
        if not versions and not self.tried_ambiguous:
            assert "read_file" in specs
            return [reading(SOURCE)]
        assert versions and not self.tried_ambiguous, tuple(specs)
        self.tried_ambiguous = True
        version, = versions
        return [edit(version, DUPLICATE, REPAIRED)]

    def __call__(self, binding, payload, destination, _remaining):
        request = json.loads(payload)
        wire.inspect_native_history(request, binding)
        calls = self.calls(request, payload)
        advertised = {tool["name"] for tool in request.get("tools", [])}
        assert all(name in advertised for name, _ in calls)
        return native_reply(binding, request, self.arm.events, destination, "range", self.arm.gate.attempts, calls)


class LegacyArm(FullHoldoutArm):
    def exchange(self, packet):
        if "verify" in packet:
            return super().exchange(packet)
        return phase.Arm.exchange(self, packet)


def make_arm(root, driver, setup, arm_type, binding, gate, allowed):
    repo = root / "repo"
    arm = arm_type("H2", root.name, root, LIMITS, gate, time.monotonic() + 90,
                   binding=binding, allowed_paths=frozenset(allowed))
    arm.verifier = VerificationBroker(root, driver, setup, {repo / "Cargo.lock": file_hash(repo / "Cargo.lock")}, ())
    return arm


def run(root, driver, setup, arm_type, binding):
    prepare(root, binding)
    repo = root / "repo"
    outside = file_hash(repo / OUTSIDE)
    gate_type = meter.Gate if arm_type == LegacyArm else ScopedGate
    gate = gate_type(binding, api.D("10"), LIMITS)
    arm = make_arm(root, driver, setup, arm_type, binding, gate, [SOURCE])
    script = RangeTask(arm)
    arm.transport = script
    result, code = drive_scoped(arm, driver, setup, "")
    assert gate.pending is None and code == 0, (result, code, (root / "driver.stderr").read_text())
    assert script.used_range and file_hash(repo / OUTSIDE) == outside
    after = (repo / SOURCE).read_text()
    events = durable_events(root, CASE, driver_exited=True)
    path_effects = [change["path"] for event in events if event["kind"] == "tool_started"
                    if isinstance(effect := event["intent"]["effect"], dict)
                    for change in effect.get("files", [])]
    if arm_type == LegacyArm:
        assert after == INITIAL.replace(ORIGINAL, DUPLICATE)
        assert path_effects == [SOURCE]
        assert arm.receipts[-1]["result"] == "tool_write_without_addressable_scope"
    else:
        assert after == INITIAL.replace(ORIGINAL, REPAIRED)
        assert result["outcome"] == "completed" and not result["missing_criteria"]
        assert path_effects == [SOURCE, SOURCE] and len(arm.verifier.started) == 2
    return {"outcome": result["outcome"], "requests": gate.attempts, "writes": len(path_effects),
            "last_exchange": arm.receipts[-1]["result"], "outside_unchanged": True}


def scope_removed_on_resume(root, driver, setup):
    binding = api.BINDINGS[0]
    prepare(root, binding)
    cfg_path = root / "case.json"
    cfg = read_json(cfg_path)
    cfg["steps"] = 3
    write_json(cfg_path, cfg)
    gate = meter.Gate(binding, api.D("10"), LIMITS)
    first = make_arm(root, driver, setup, FullHoldoutArm, binding, gate, [SOURCE])
    first.transport = RangeTask(first)
    result, code = drive_scoped(first, driver, setup, "")
    assert code == 0 and result["outcome"] == "budget_exhausted" and gate.attempts == 3
    assert first.transport.tried_ambiguous and not first.transport.used_range
    before = {path: file_hash(root / "repo" / path) for path in (SOURCE, OUTSIDE)}
    saved = durable_events(root, CASE, driver_exited=True)

    # Keep the exact candidate and ledger. The trusted evaluator narrows scope
    # for the next run, after the previously permitted write and its failed test.
    cfg["write_paths"] = [OUTSIDE]
    write_json(cfg_path, cfg)
    resumed = make_arm(root, driver, setup, FullHoldoutArm, binding, gate, [OUTSIDE])
    resumed.events.extend(first.events)
    resumed.transport = first.transport
    resumed.transport.arm = resumed
    report, code = drive_scoped(resumed, driver, setup, "", resume=True)
    assert gate.pending is None and resumed.transport.used_range
    assert gate.attempts == 4 and report is None and code != 0, (report, code)
    assert "Evaluation write scope denied resolved path" in (root / "driver.stderr").read_text()
    assert {path: file_hash(root / "repo" / path) for path in before} == before
    new_events = durable_events(root, CASE, driver_exited=True)[len(saved):]
    assert not any(event["kind"] == "tool_started" for event in new_events)
    return {"scoped_resume": True, "requests": gate.attempts, "settled_typed_range": True,
            "write_intents_on_resume": 0, "outside_unchanged": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", required=True, type=Path)
    parser.add_argument("--driver-sha256", required=True)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    driver, out = args.driver.resolve(), args.output.resolve()
    holdout.match_hash(driver, args.driver_sha256)
    if out.is_relative_to(holdout.HERE.parent.parent):
        parser.error("Use a new private output directory outside the project.")
    out.mkdir(mode=0o700)
    setup = holdout.prepare_environment(out)
    result = {"driver_sha256": args.driver_sha256, "provider_requests": 0}
    for name, arm, binding in (("current", FullHoldoutArm, api.BINDINGS[0]),
                               ("legacy", LegacyArm, api.BINDINGS[0]),
                               ("flash", FullHoldoutArm, api.BINDINGS[1])):
        result[name] = run(out / name, driver, setup, arm, binding)
        write_json(out / "summary.json", result)
    result["scope_removed"] = scope_removed_on_resume(out / "scope-removed", driver, setup)
    write_json(out / "summary.json", result)


if __name__ == "__main__":
    main()
