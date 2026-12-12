"""Preflight the full harness and minimal loop on the same frozen H2 contract."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
import json
import os
from pathlib import Path
import time

import holdout
from brokered_verification import VerificationBroker, track_public_overlay
import offline_c2_wire as wire
import phase_a as api
import phase_c as phase
import replay_holdout_behavior as behavior
import replay_structured_holdout as structured
import scoped_exchange
from replay_holdout_pair import (
    LIMITS, PROFILE as MINIMAL_PROFILE, READ_TOOLS, SCOPE_STOP,
    prepare_arm, reference_actions,
)
from replay_holdout_recovery import native_reply, reading
from replay_pair_readiness import recorded_task
from shared import file_hash, patch, read_json, runtime, write_json

CASE = "H2"
NAMES = ("minimal", "jiguang")
PROFILES = dict(zip(NAMES, (MINIMAL_PROFILE, structured.PROFILE), strict=True))
PROBE_TOOLS = READ_TOOLS | {"submit_solution", "plan_change"}
PATH_WRITES = {"create_file", "edit_file", "write_file"}
RANGE_WRITES = {"edit_lines", "edit_line_ranges"}


def tool_calls(response, binding):
    if binding.responses:
        return phase.responses_calls(response.output)
    return ((item.get("name"), item.get("input")) for item in response.output
            if item.get("type") == "tool_use")


def write_targets(name, arguments):
    if name not in PATH_WRITES | {"apply_patch"}:
        raise phase.ScopeDenied(SCOPE_STOP)
    if not isinstance(arguments, dict):
        return ()
    if name in PATH_WRITES:
        return (arguments.get("path"),)
    edits = arguments.get("edits")
    if not isinstance(edits, list):
        return ()
    return (edit.get("path") for edit in edits if isinstance(edit, dict))


@dataclass
class FullHoldoutArm(phase.Arm):
    allowed_paths: frozenset = frozenset()
    resolved_scope: bool = False
    verifier = None

    def exchange(self, packet):
        if "verify" in packet:
            if self.verifier is None or set(packet) != {"verify"}:
                raise ValueError("Unexpected verification packet.")
            return self.verifier.exchange(packet["verify"], self.events, self.deadline)
        if self.transport is api.send:
            raise ValueError("This preflight requires an explicit local transport.")
        return scoped_exchange.exchange(self, packet)

    def check_scope(self, response):
        for name, arguments in tool_calls(response, self.binding):
            if name in PROBE_TOOLS:
                continue
            if self.resolved_scope and name in RANGE_WRITES:
                continue
            targets = write_targets(name, arguments)
            # Leave schema failures to the harness. Deny any supplied, addressable
            # path outside the freeze before forwarding even one call in the batch.
            if any(isinstance(path, str) and path not in self.allowed_paths for path in targets):
                raise phase.ScopeDenied(SCOPE_STOP)


def drive_scoped(arm, driver, setup, rules, *, resume=False):
    mode = "--scoped-resume" if resume else "--scoped-pair"
    launch, rules = structured.driver_for_boundary(arm.root, driver, mode, rules)
    arm.resolved_scope = True
    return behavior.drive_protected(arm, launch, setup, rules)


def ordered_arms(model_index):
    return NAMES if model_index % 2 == 0 else tuple(reversed(NAMES))


def prepare_contract(root, frozen, assets, case, binding, name, setup, public):
    task = prepare_arm(root, frozen, assets, case, binding, name, setup)
    probe, exclude, rules = behavior.public_inputs(case, public, root)
    behavior.confirm_protection(root, setup, probe, exclude, rules)
    track_public_overlay(root / "repo", probe)
    behavior.store_public_criterion(root, task, case["package"], case["id"])
    for criterion in task["acceptance_criteria"]:
        criterion["kind"] = ({"isolated_cargo_test": {"name": behavior.TEST}}
                             if criterion["id"] == behavior.CHECK else "isolated_behavior")
    fixture = read_json(root / "case.json")
    fixture.update(task=task, profile=PROFILES[name], minimal=name == "minimal",
                   write_paths=case["paths"], brokered_verification=True)
    write_json(root / "case.json", fixture)
    rules += f" (deny file-write* (literal {json.dumps(str(root / 'case.json'))}))"
    return task, rules, {probe: file_hash(probe), exclude: file_hash(exclude)}


class ScriptedTask:
    def __init__(self, arm, actions, candidate):
        self.arm = arm
        self.actions = iter(actions)
        self.edit = next(self.actions)
        self.candidate = candidate
        self.anchors = structured.source_anchors(actions, structured.selected_paths(actions))
        self.reread = set()
        self.number = 0

    def calls(self, request, payload):
        if self.number == 1:
            return [("verify", {"criterion_id": behavior.CHECK})]
        if self.number == 2:
            failure, = behavior.verification_receipts(self.arm.events)
            assert structured.active_diagnostic(payload, failure), failure
            return [reading(path) for path, _ in self.anchors]
        if self.number == 3 and self.candidate:
            return [("submit_solution", structured.proposal(self.arm.events, self.anchors, payload))]
        if self.edit:
            calls = structured.edit_or_read(self.arm.root / "repo", request, self.edit,
                                            self.reread, separate_reads=True)
            if calls[0][0] == "apply_patch":
                self.edit = next(self.actions, None)
            return calls
        verified = {result["criterion"] for result in behavior.verification_receipts(self.arm.events)
                    if result["status"] == "ok"}
        pending = [check for check in ("public-build", behavior.CHECK) if check not in verified]
        if pending:
            assert not self.candidate, "The harness did not schedule its registered checks."
            return [("verify", {"criterion_id": pending[0]})]
        return []

    def __call__(self, binding, payload, destination, _remaining):
        self.number += 1
        request = json.loads(payload)
        wire.inspect_native_history(request, binding)
        calls = self.calls(request, payload)
        advertised = {tool["name"] for tool in request.get("tools", [])}
        assert all(name in advertised for name, _ in calls), (self.number, calls)
        return native_reply(binding, request, self.arm.events, destination, "preflight", self.number, calls)


def metrics(arm, task, result):
    run, = (event["run"] for event in arm.events if event["kind"] == "run_started")
    receipts = structured.ledger_receipts(arm.events)
    fields = {key: run[key] for key in ("budget", "model", "profile", "baseline", "granted_commands")}
    return {
        **fields, **phase.event_metrics(arm.events), "task_sha256": api.digest(api.wire(task)),
        "solutions": sum(i["call"]["tool"] == "submit_solution" and r["status"] == "ok"
                         for i, r in receipts),
        "dispatched_plans": sum(i["call"]["tool"] == "plan_change" and r["status"] == "ok"
                                and bool(i["call"].get("solution_step")) for i, r in receipts),
        "outcome": result["outcome"],
        "verified": sorted(check["criterion_id"] for check in result["verified_checks"]),
        "requests": arm.gate.attempts,
        "simulated_usage": {"input": arm.gate.input, "output": arm.gate.output},
    }


def run_arm(root, frozen, assets, case, binding, name, setup, public, driver, actions):
    task, rules, protected = prepare_contract(root, frozen, assets, case, binding, name, setup, public)
    gate = scoped_exchange.ScopedGate(binding, api.D("100"), LIMITS)
    arm = FullHoldoutArm(case["id"], name, root, LIMITS, gate, time.monotonic() + LIMITS["seconds"],
                         binding=binding, allowed_paths=frozenset(case["paths"]))
    arm.verifier = VerificationBroker(root, driver, setup, protected, (assets, public.parent))
    arm.transport = ScriptedTask(arm, actions, candidate=name == "jiguang")
    result, code = drive_scoped(arm, driver, setup, rules)
    assert result and code == 0 and not arm.stop and gate.pending is None, (
        code, arm.stop, root / "driver.stderr",
    )
    assert result["known_tokens"] == gate.input + gate.output
    assert not result["unmeasured_requests"] and not result["token_budget_overrun"]
    assert recorded_task(root, task["id"]) == task
    assert {path: file_hash(path) for path in protected} == protected
    row = metrics(arm, task, result)
    assert row["outcome"] == "completed" and row["verified"] == [behavior.CHECK, "public-build"]
    assert row["solutions"] == row["dispatched_plans"] == (name == "jiguang")
    assert len(arm.verifier.started) == 3
    assert row["failed_verification_tools"] == 1
    for intent, tool_result in structured.ledger_receipts(arm.events):
        if intent["call"]["tool"] == "verify":
            proof = tool_result["verification_evidence"]
            assert proof["before"] == proof["isolated_input"] == proof["after"]
    candidate = root / "candidate.patch"
    candidate.write_bytes(patch(root / "repo"))
    return {**row, "arm": name, "patch_sha256": file_hash(candidate)}, candidate


def compare_pair(rows):
    left, right = rows
    if {row["arm"]: row["profile"] for row in rows} != PROFILES:
        raise ValueError("Paired preflight did not use the frozen profiles.")
    for field in ("budget", "model", "baseline", "granted_commands",
                  "task_sha256"):
        if left[field] != right[field]:
            raise ValueError(f"Paired preflight differed for {field}.")


def evaluate(out, frozen, assets, case, public, driver, report):
    setup = holdout.prepare_environment(out)
    actions, reference = reference_actions(frozen, case, assets, out, "reference")

    def run_pair(index, binding):
        pair = []
        for name in ordered_arms(index):
            row, candidate = run_arm(out / binding.model / name, frozen, assets, case, binding,
                                     name, setup, public, driver, actions)
            assert row["patch_sha256"] == reference
            pair.append(row)
        compare_pair(pair)
        return binding.model, pair, candidate

    # This is a local Fake preflight. Keep each pair in its frozen order while
    # sandboxed Cargo checks in different pairs can build concurrently.
    with ThreadPoolExecutor(max_workers=len(api.BINDINGS)) as pool:
        futures = [pool.submit(run_pair, index, binding) for index, binding in enumerate(api.BINDINGS)]
        for future in futures:
            model, pair, candidate = future.result()
            report["pairs"][model] = pair
            write_json(out / "summary.json", report)
    # All six arms produced the same patch digest. Score it once on a new tree.
    grade = holdout.grade(frozen, case, candidate, out / "independent",
                          {**setup, "private_root": assets})
    assert grade["passed"], grade
    report.update(independent=grade, passed=True)
    write_json(out / "summary.json", report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("manifest", "public", "driver", "output"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    for name in ("manifest-sha256", "public-sha256", "driver-sha256"):
        parser.add_argument(f"--{name}", required=True)
    args = parser.parse_args()
    manifest, public, driver, out = (path.resolve() for path in (args.manifest, args.public, args.driver, args.output))
    assets = manifest.parent
    if any(out.is_relative_to(path) for path in (holdout.HERE.parent.parent, assets, public.parent)):
        parser.error("Use a new private output directory outside the project and the frozen assets.")
    frozen = holdout.load_frozen(manifest, args.manifest_sha256)
    holdout.match_hash(driver, args.driver_sha256)
    holdout.match_hash(public, args.public_sha256)
    inputs = read_json(public)
    assert inputs["holdout_manifest_sha256"] == args.manifest_sha256
    holdout.match_hash(Path(behavior.__file__), inputs["runner_sha256"])
    holdout.match_hash(public.parent / f"{CASE}.rs", inputs["assets"][f"{CASE}.rs"])
    if runtime(holdout.HERE) != frozen["runtime"]:
        raise ValueError("The installed toolchain or OS differs from the frozen runtime.")
    case, = (case for case in frozen["cases"] if case["id"] == CASE)
    os.umask(0o077)
    out.mkdir(mode=0o700)
    (out / "isolation-marker").write_text("Private sibling data.\n")
    report = {"frozen_sha256": args.manifest_sha256, "public_sha256": args.public_sha256,
              "driver_sha256": args.driver_sha256, "profiles": PROFILES,
              "case": CASE, "tree": frozen["tree"], "limits": LIMITS,
              "provider_requests": 0, "pairs": {}, "passed": False}
    write_json(out / "summary.json", report)
    evaluate(out, frozen, assets, case, public, driver, report)


if __name__ == "__main__":
    main()
