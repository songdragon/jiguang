"""Rehearse both candidate loops against the frozen H4 contract without model traffic."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
import time

from brokered_verification import VerificationBroker, track_public_overlay
import holdout
from judge import allow_patch
import metered_holdout as meter
import offline_c2_wire as wire
import phase_a as api
import replay_full_holdout_pair as paired
import replay_holdout_behavior as behavior
from replay_holdout_pair import prepare_arm, reference_actions
from replay_holdout_recovery import native_reply, reading
from replay_pair_readiness import recorded_task
import replay_structured_holdout as structured
from scoped_exchange import ScopedGate
from shared import checkout, file_hash, git, read_json, runtime, write_json


FROZEN_SHA = "137777d2a7adde72c60a0c151d05e13ed118a84ad718680db64cd433df1afb0c"
PUBLIC_SHA = "4805e76428abac51e10205ec6481a6bcd9fcba17b42bff2c09d33189c7b704ae"
CHECKS = (behavior.CHECK, "public-build")
ENTRYPOINT = "crates/jiguang-cli/src/main.rs"


def prepare_plan(configuration, frozen_path, public, out):
    inherited, inherited_sha, _, _ = meter.check_plan(configuration)
    driver, frozen_path, public, out = meter.find_inputs(
        dict(inherited["paths"], frozen=frozen_path, public=public, output=out)
    )
    if out == Path(inherited["paths"]["output"]):
        raise ValueError("Use a new output directory for the offline comparison.")
    frozen = holdout.load_frozen(frozen_path, FROZEN_SHA)
    holdout.match_hash(public, PUBLIC_SHA)
    case, = frozen["cases"]
    fixture = read_json(public)
    criterion = fixture["criterion"]
    if (case["id"] != "H4" or fixture["holdout_manifest_sha256"] != FROZEN_SHA
            or criterion["id"] != behavior.CHECK or criterion["test"] != behavior.TEST
            or runtime(meter.FOLDER) != frozen["runtime"]):
        raise ValueError("The H4 public contract must match the frozen task and runtime.")
    probe_name = f"{case['id']}.rs"
    probe_hash = fixture["assets"][probe_name]
    holdout.match_hash(public.parent / probe_name, probe_hash)
    plan = dict(inherited,
                case=case["id"], tree=frozen["tree"], runtime=frozen["runtime"],
                paths={"driver": str(driver), "frozen": str(frozen_path),
                       "public": str(public), "output": str(out)},
                inputs_sha256=dict(inherited["inputs_sha256"], frozen=FROZEN_SHA, public=PUBLIC_SHA),
                public_asset_sha256=probe_hash, case_write_paths=case["paths"],
                runner_sha256=dict(inherited["runner_sha256"],
                                   **{Path(__file__).name: file_hash(Path(__file__))}),
                offline_only=True, configuration_sha256=inherited_sha)
    return plan, frozen, case, criterion


def prepare_trial(root, binding, name, plan, frozen, case, criterion, driver, setup, resolved):
    assets = Path(plan["paths"]["frozen"]).parent
    public = Path(plan["paths"]["public"])
    task = prepare_arm(root, frozen, assets, case, binding, name, setup)
    probe, exclude, rules = behavior.public_inputs(case, public, root)
    behavior.confirm_protection(root, setup, probe, exclude, rules)
    track_public_overlay(root / "repo", probe)
    task["acceptance_criteria"][0]["kind"] = "isolated_behavior"
    task["acceptance_criteria"].append({
        "id": criterion["id"], "requirement": criterion["requirement"],
        "kind": {"isolated_cargo_test": {"name": criterion["test"]}},
        "argv": ["cargo", "test", "--offline", "--locked", "-p", case["package"],
                 "--test", behavior.TARGET, "--", criterion["test"], "--exact", "--test-threads=1"],
    })
    fixture_path = root / "case.json"
    fixture = read_json(fixture_path)
    limits = plan["limits_per_arm"]
    fixture.update(task=task, profile=plan["profiles"][name], minimal=name == "minimal",
                   write_paths=case["paths"], brokered_verification=True,
                   steps=limits["steps"], tools=limits["tools"], seconds=limits["seconds"],
                   tokens=limits["input"] + limits["output"], output_tokens=limits["output_per_request"])
    write_json(fixture_path, fixture)
    rules += f" (deny file-write* (literal {json.dumps(str(fixture_path))}))"
    protected = {path: file_hash(path) for path in (probe, exclude, fixture_path)}
    model, = (row for row in plan["models"] if row["model"] == binding.model)
    gate = ScopedGate(binding, api.D(model["per_arm_fee"]), limits)
    arm = meter.PlannedArm(case["id"], name, root, limits, gate,
                           time.monotonic() + limits["seconds"], binding=binding,
                           allowed_paths=frozenset(case["paths"]), resolved_model=resolved)
    arm.expected_model, arm.expected_profile = model, plan["profiles"][name]
    arm.verifier = VerificationBroker(root, driver, setup, protected, (assets, public.parent))
    return arm, task, rules, protected


def applied_tree(archive, base_tree, case, patch, scratch):
    """Compare source contents and modes without depending on diff serialization."""
    with TemporaryDirectory(prefix="tree-proof-", dir=scratch) as folder:
        repo = Path(folder) / "repo"
        checkout(archive, repo, base_tree)
        allowed, reason = allow_patch(repo, patch, case)
        if not allowed:
            raise ValueError(f"Cannot inspect the resulting source tree: {reason}")
        return git(repo, "write-tree").decode().strip()


def recorded_candidate_trees(pairs, archive, base_tree, case, scratch):
    trees = {}
    for row, candidate in pairs:
        digest = row["patch_sha256"]
        holdout.match_hash(candidate, digest)
        if not row["independent"]["scope"]:
            continue
        if digest not in trees:
            trees[digest] = applied_tree(archive, base_tree, case, candidate, scratch)
        row["candidate_tree"] = trees[digest]


def artifact_solution(arm, anchors, payload, requirement):
    reads = [(intent, result) for intent, result in structured.ledger_receipts(arm.events)
             if intent["call"]["tool"] == "read_file" and result["status"] == "ok"]
    citations = []
    for path, symbol in anchors:
        intent, result = next((intent, result) for intent, result in reads
                              if intent["call"]["path"] == path and symbol in result["output"])
        execution = intent["execution_id"]
        assert execution.encode() in payload and result["file_read_sha256"].encode() in payload
        citations.append({"id": f"source-{len(citations)+1}", "read_execution_id": execution,
                          "symbol": symbol, "finding": "This source defines a boundary of artifact export."})
    paths = sorted(arm.allowed_paths)
    return {"solution": {
        "problem": {"current": "The CLI cannot retrieve a committed task artifact.",
                    "expected": [{"id": "artifact", "observation": requirement}], "constraints": []},
        "evidence": citations,
        "approach": {"flow": "Connect the CLI entrypoint to a task event lookup and a verified blob read.",
                     "invariants": ["Export exact bytes from a committed reference in the selected task."],
                     "failure_handling": "Report absent or corrupt evidence without emitting partial output."},
        "steps": [{"id": "export", "covers": ["artifact"], "behavior": requirement,
                   "entrypoint": ENTRYPOINT, "paths": paths, "required_edits": paths,
                   "evidence_ids": [ref["id"] for ref in citations], "criterion_id": "public-build",
                   "behavior_check": {"kind": "registered", "criterion_id": behavior.CHECK,
                                      "expected_signal": "The public exact-byte behavior test runs and passes."}}],
    }}


class ScriptedExport:
    def __init__(self, arm, actions, criterion):
        self.arm = arm
        self.requirement = criterion["requirement"]
        additions = [action for action in actions if action[0] == "create_file"]
        existing = [action for action in actions if action[0] == "apply_patch"]
        paths = [action[1]["edits"][0]["path"] for action in existing]
        assert ENTRYPOINT in paths and len(additions) + len(existing) == len(actions)
        # A plan owns both the entrypoint change and the new file in one batch.
        self.batches = iter([action, *(additions if path == ENTRYPOINT else [])]
                            for action, path in zip(existing, paths, strict=True))
        self.batch = next(self.batches)
        self.pending_call_ids = []
        self.anchors = structured.source_anchors(existing, paths)
        self.reread = set()
        self.attempt = 0

    def confirm_previous_write(self):
        if not self.pending_call_ids:
            return
        settled = {(intent.get("replay") or {}).get("call", {}).get("call_id"): result["status"]
                   for intent, result in structured.ledger_receipts(self.arm.events)}
        assert all(settled.get(call_id) == "ok" for call_id in self.pending_call_ids), (
            "The previous write batch did not fully settle.", self.pending_call_ids)
        self.pending_call_ids = []
        self.batch = next(self.batches, None)

    def calls(self, request, payload):
        if self.attempt == 1:
            return [("verify", {"criterion_id": behavior.CHECK})]
        if self.attempt == 2:
            failure, = behavior.verification_receipts(self.arm.events)
            assert structured.active_diagnostic(payload, failure), "The red test must reach the model."
            return [reading(path) for path, _ in self.anchors]
        if self.attempt == 3 and self.arm.name == "jiguang":
            return [("submit_solution", artifact_solution(self.arm, self.anchors, payload, self.requirement))]
        self.confirm_previous_write()
        if self.batch:
            first, *additions = self.batch
            calls = structured.edit_or_read(self.arm.root / "repo", request, first,
                                            self.reread, separate_reads=True)
            if calls[0][0] == "apply_patch":
                calls.extend(additions)
                self.pending_call_ids = [f"h4_{self.attempt}_{index}" for index in range(len(calls))]
            return calls
        verified = {row["criterion"] for row in behavior.verification_receipts(self.arm.events)
                    if row["status"] == "ok"}
        pending = [name for name in CHECKS if name not in verified]
        if pending:
            assert self.arm.name == "minimal", "The harness did not schedule the required checks."
            return [("verify", {"criterion_id": pending[0]})]
        return []

    def __call__(self, binding, body, destination, _remaining):
        self.attempt += 1
        request = json.loads(body)
        try:
            wire.inspect_native_history(request, binding)
            calls = self.calls(request, body)
            advertised = {tool["name"] for tool in request.get("tools", [])}
            choice = request.get("tool_choice")
            if isinstance(choice, dict) and choice.get("type") == "allowed_tools":
                callable_names = {tool["name"] for tool in choice["tools"]}
                assert callable_names <= advertised
                advertised = callable_names
            if self.arm.name == "jiguang" and not calls:
                assert "verify" not in advertised, "Review may only use existing check evidence."
            assert all(name in advertised for name, _ in calls), (self.attempt, calls)
            return native_reply(binding, request, self.arm.events, destination, "h4", self.attempt, calls)
        except AssertionError as error:
            self.arm.stop = "offline_fixture_contract_failed"
            (self.arm.root / "fixture-error.txt").write_text(f"Attempt {self.attempt}: {error}\n")
            raise ValueError(self.arm.stop) from error


def replay(plan, frozen, case, criterion):
    out = Path(plan["paths"]["output"])
    out.mkdir(mode=0o700)
    digest = api.digest(meter.canonical(plan))
    write_json(out / "manifest.json", {"plan": plan, "sha256": digest})
    driver = out / "candidate-driver"
    shutil.copyfile(plan["paths"]["driver"], driver)
    holdout.match_hash(driver, plan["inputs_sha256"]["driver"])
    driver.chmod(0o500)
    setup = holdout.prepare_environment(out)
    assets = Path(plan["paths"]["frozen"]).parent
    actions, reference_sha = reference_actions(frozen, case, assets, out, "reference")
    archive = assets / "base.tar"
    reference = applied_tree(archive, frozen["tree"], case, assets / case["assets"] / "reference.patch", out)
    bindings = {binding.model: binding for binding in api.BINDINGS}

    def trial(model, name, resolved):
        root = out / model / name
        arm, task, rules, protected = prepare_trial(root, bindings[model], name, plan, frozen, case,
                                                    criterion, driver, setup, resolved)
        arm.transport = ScriptedExport(arm, actions, criterion)
        entry = meter.run_trial(arm, task, rules, protected, driver, setup)
        if entry[0]["stage_stop"] is None:
            assert recorded_task(root, task["id"]) == task
        return entry

    with ThreadPoolExecutor(max_workers=len(bindings)) as pool:
        work = [pool.submit(meter.execute_serial, {"models": [model]}, trial, lambda _: None)
                for model in plan["models"]]
        pairs = [entry for group in work for entry in group.result()]
    runs = [row for row, _ in pairs]
    started = {(row["model"], row["arm"]) for row in runs}
    missing = [{"model": model["model"], "arm": arm} for model in plan["models"]
               for arm in model["arm_order"] if (model["model"], arm) not in started]
    summary = {"manifest_sha256": digest, "offline": True, "model_service_requests": 0,
               "planned_arms": 2 * len(bindings), "runs": runs, "unstarted_arms": missing,
               "reference_patch_sha256": reference_sha, "reference_tree": reference}
    meter.save_summary(out, summary)
    meter.inspect_pairs(runs)
    meter.finish_grading(out, summary, pairs, frozen, case, setup, assets)
    recorded_candidate_trees(pairs, archive, frozen["tree"], case, out)
    summary["passed"] = not missing and all(
        not row["stage_stop"] and row["complete_delivery"] and row.get("candidate_tree") == reference
        and row["contract"]["solutions"] == row["contract"]["dispatched_plans"] == (row["arm"] == "jiguang")
        and row["contract"]["verified"] == sorted(CHECKS) and row["failed_verification_tools"] == 1
        for row in runs
    )
    meter.save_summary(out, summary)
    if summary["passed"]:
        meter.validate_preflight(summary, plan, digest)
    print(f"H4 offline comparison: {sum(row['complete_delivery'] for row in runs)}/{len(runs)} complete")
    return 0 if summary["passed"] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("configuration", "frozen", "public", "output"):
        parser.add_argument(f"--{arg}", required=True, type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    return replay(*prepare_plan(args.configuration, args.frozen, args.public, args.output))


if __name__ == "__main__":
    raise SystemExit(main())
