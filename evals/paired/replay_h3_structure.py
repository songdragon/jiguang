"""Compare full-harness H3 delivery with and without its declared structural check."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from copy import deepcopy
import json
import os
from pathlib import Path
import shutil

from brokered_verification import VerificationBroker
import holdout
import metered_holdout as meter
import offline_c2_wire as wire
import phase_a as api
import replay_full_holdout_pair as full
import replay_h4_pair as pair
import replay_holdout_behavior as behavior
from replay_holdout_pair import fragments
from replay_holdout_recovery import durable_events, native_reply, reading
import replay_structured_holdout as structured
from shared import file_hash, patch, read_json, write_json


CHECK = "public-structure"
TEST = "public_structure"
REQUIREMENT = "The report declares and contains the private repository module required by the task."
MARKER = b"public-structure: the report must declare its private repository module"
REPORT = "crates/jiguang-platform/src/workspace/report.rs"
STRUCTURE = Path(__file__).parent / "fixtures" / "h3_structure.rs"


def install_public_fixture(source, output):
    manifest = read_json(source)
    original = source.parent / "H3.rs"
    holdout.match_hash(original, manifest["assets"][original.name])
    output.mkdir(mode=0o700)
    combined = output / original.name
    combined.write_bytes(original.read_bytes() + b"\n" + STRUCTURE.read_bytes())
    result = output / "manifest.json"
    write_json(result, {"original_sha256": file_hash(original), "structure_sha256": file_hash(STRUCTURE),
                        "combined_sha256": file_hash(combined)})
    return result


def register_structure(task, case, case_file):
    task["acceptance_criteria"].append({
        "id": CHECK, "kind": {"isolated_cargo_test": {"name": TEST}}, "requirement": REQUIREMENT,
        "argv": ["cargo", "test", "--offline", "--locked", "-p", case["package"], "--test",
                 behavior.TARGET, "--", TEST, "--exact", "--test-threads=1"],
    })
    fixture = read_json(case_file)
    write_json(case_file, dict(fixture, task=task))


class StructuralRefactor:
    def __init__(self, arm, reference, require_structure):
        self.arm = arm
        self.report = arm.root / "repo" / REPORT
        self.require_structure = require_structure
        self.initial = self.report.read_text()
        assert self.initial.count("report_settings(") == 2
        self.partial = self.initial.replace("report_settings(", "read_report_settings(")
        self.reference = reference
        self.targets = [REPORT, *(path for path in reference if path != REPORT)]
        assert len(self.targets) == 2
        self.attempt = 0
        self.partial_written = False
        self.counterevidence = None
        self.original = None
        self.revised = False
        self.final_written = False
        self.reread = set()

    def solution(self, payload, *, revised=False):
        observations = structured.ledger_receipts(self.arm.events)
        symbol = "pub(super) fn changes("
        intent, result = next((intent, result) for intent, result in reversed(observations)
                              if intent["call"]["tool"] == "read_file"
                              and intent["call"]["path"] == REPORT and result["status"] == "ok"
                              and symbol in result["output"])
        execution = intent["execution_id"]
        assert execution.encode() in payload and result["file_read_sha256"].encode() in payload
        solution = {
            "problem": {"current": "Report assembly owns the isolated Git repository construction.",
                        "expected": [{"id": "boundary", "observation": REQUIREMENT}], "constraints": []},
            "evidence": [{"id": "report", "read_execution_id": execution, "symbol": symbol,
                          "finding": "The report source contains the repository setup."}],
            "approach": {"flow": "Prepare the report for extraction with a local helper rename.",
                         "invariants": ["Preserve report output and its public entrypoint."],
                         "failure_handling": "Preserve the existing error and cancellation behavior."},
            "steps": [{"id": "prepare", "covers": ["boundary"], "behavior": REQUIREMENT,
                       "entrypoint": REPORT, "paths": [REPORT], "required_edits": [REPORT],
                       "evidence_ids": ["report"], "criterion_id": "public-build",
                       "behavior_check": {"kind": "registered", "criterion_id": behavior.CHECK,
                                          "expected_signal": "The frozen public report test executes and passes."}}],
        }
        if revised:
            assert self.original is not None and self.counterevidence is not None
            solution["problem"] = deepcopy(self.original["problem"])
            solution["approach"]["flow"] = "Extract isolated repository construction into the required submodule."
            solution["steps"][0].update(id="extract", paths=self.targets,
                                        required_edits=self.targets, criterion_id=CHECK)
            published, = [value for call, value in observations
                          if call["call"]["tool"] == "submit_solution" and value["status"] == "ok"]
            acceptance = json.loads(published["output"])
            assert self.counterevidence.encode() in payload and acceptance["solution_id"].encode() in payload
            solution["revision_of"] = {
                "solution_id": acceptance["solution_id"], "version": acceptance["version"],
                "reason": "The registered structure check confirms a helper rename left the module boundary missing.",
                "receipt_ids": [self.counterevidence],
            }
        return solution

    def edit(self, request, before, after):
        version = api.digest(before.encode())
        edits = [{"path": REPORT, "expected_sha256": version, "old": old, "new": new}
                 for old, new in fragments(before, after)]
        return structured.edit_or_read(self.arm.root / "repo", request, ("apply_patch", {"edits": edits}),
                                       self.reread, separate_reads=False)

    def calls(self, request, payload):
        if self.attempt <= 2:
            return [("verify", {"criterion_id": ("public-build", behavior.CHECK)[self.attempt - 1]})]
        if self.attempt == 3:
            return []
        if self.attempt == 4:
            assert b"submit the requested implementation solution before finishing" in payload
            return [reading(REPORT)]
        if self.attempt == 5:
            self.original = self.solution(payload)
            return [("submit_solution", {"solution": self.original})]
        if not self.partial_written:
            calls = self.edit(request, self.initial, self.partial)
            self.partial_written = calls[0][0] == "apply_patch"
            return calls
        if not self.require_structure or self.final_written:
            return []
        if self.counterevidence is None:
            intent, result = next((intent, result) for intent, result in reversed(
                structured.ledger_receipts(self.arm.events))
                if intent["call"] == {"tool": "verify", "criterion_id": CHECK} and result["status"] == "error")
            proof = result["verification_evidence"]
            assert proof["cargo_test"] == {"name": TEST, "status": "not_passed"} and MARKER in payload
            self.counterevidence = intent["execution_id"]
            return [reading(REPORT)]
        if not self.revised:
            self.revised = True
            return [("submit_solution", {"solution": self.solution(payload, revised=True)})]
        calls = self.edit(request, self.partial, self.reference[REPORT].decode())
        if calls[0][0] == "apply_patch":
            self.final_written = True
            calls.extend(("create_file", {"path": path, "contents": self.reference[path].decode()})
                         for path in self.targets if path != REPORT)
        return calls

    def __call__(self, binding, payload, destination, _remaining):
        self.attempt += 1
        request = json.loads(payload)
        try:
            wire.inspect_native_history(request, binding)
            calls = self.calls(request, payload)
            offered = {tool["name"] for tool in request.get("tools", [])}
            assert all(name in offered for name, _ in calls), (calls, offered)
            return native_reply(binding, request, self.arm.events, destination, "h3", self.attempt, calls)
        except (AssertionError, StopIteration) as error:
            self.arm.stop = "offline_fixture_contract_failed"
            (self.arm.root / "fixture-error.txt").write_text(f"Attempt {self.attempt}: {error}\n")
            raise ValueError(self.arm.stop) from error


def prepare_structural_arm(root, binding, plan, frozen, case, driver, setup, reference, require_structure):
    criterion = {"requirement": behavior.REQUIREMENTS[case["id"]], "id": behavior.CHECK, "test": behavior.TEST}
    arm, task, rules, protected = pair.prepare_trial(root, binding, "jiguang", plan, frozen, case,
                                                   criterion, driver, setup, None)
    case_file = root / "case.json"
    if require_structure:
        register_structure(task, case, case_file)
        protected[case_file] = file_hash(case_file)
    private = tuple(Path(plan["paths"][key]).parent for key in ("frozen", "public"))
    arm.verifier = VerificationBroker(root, driver, setup, protected, private)
    arm.transport = StructuralRefactor(arm, reference, require_structure)
    return arm, task, rules, protected


def verify_final_structure(records):
    report = records[-1]["report"]
    proofs = {check["criterion_id"]: check["evidence"] for check in report["verified_checks"]}
    assert set(proofs) == {"public-build", behavior.CHECK, CHECK}
    assert all(proof["before"] == proof["after"] == proof["isolated_input"] == report["workspace_snapshot"]
               and proof["exit_code"] == 0 for proof in proofs.values())


def run_arm(root, binding, plan, frozen, case, driver, setup, reference, require_structure):
    arm, task, rules, protected = prepare_structural_arm(
        root, binding, plan, frozen, case, driver, setup, reference, require_structure,
    )
    row, candidate = meter.run_trial(arm, task, rules, protected, driver, setup)
    assert row["stage_stop"] is None and row["outcome"] == "completed", row["stage_stop"]
    records = durable_events(root, task["id"], driver_exited=True)
    assert records[0]["task"] == task and records[1:] == arm.events
    contract = row["contract"]
    checks = behavior.verification_receipts(arm.events)
    assert checks[:2] == [
        {"criterion": "public-build", "status": "ok", "named": None, "exit_code": 0},
        {"criterion": behavior.CHECK, "status": "ok",
         "named": {"name": behavior.TEST, "status": "passed"}, "exit_code": 0},
    ]
    failures = [event["error"]["message"] for event in records
                if event["kind"] == "model_finished" and event.get("error")]
    assert len(failures) == 1 and "submit the requested implementation solution" in failures[0]
    if require_structure:
        assert contract["solutions"] == contract["dispatched_plans"] == 2
        structure = [check for check in checks if check["criterion"] == CHECK]
        assert [check["status"] for check in structure] == ["error", "ok"]
        verify_final_structure(records)
    else:
        assert contract["solutions"] == contract["dispatched_plans"] == 1
        assert all(check["status"] == "ok" for check in checks) and row["patch_bytes"] > 0
    return row, candidate


def resume_after_red(root, binding, plan, frozen, case, driver, setup, reference):
    # The local fault limits the first run, while the paired meter keeps the
    # original cumulative limit across both runs.
    bounded_run = dict(plan, limits_per_arm=dict(plan["limits_per_arm"], steps=6))
    arm, task, rules, protected = prepare_structural_arm(
        root, binding, bounded_run, frozen, case, driver, setup, reference, True,
    )
    arm.gate.limits = plan["limits_per_arm"]
    paused, code = full.drive_scoped(arm, driver, setup, rules)
    assert paused is not None and code == 0 and not arm.stop, (paused, code, arm.stop)
    assert paused["outcome"] == "budget_exhausted" and paused["steps"] == arm.gate.attempts == 6
    before = durable_events(root, task["id"], driver_exited=True)
    assert before[0]["task"] == task and before[1:] == arm.events
    assert {check["criterion_id"] for check in paused["verified_checks"]} == {"public-build", behavior.CHECK}
    contract_red, = (check for check in behavior.verification_receipts(arm.events) if check["criterion"] == CHECK)
    assert contract_red["status"] == "error"
    before_usage = arm.gate.input + arm.gate.output
    assert before_usage == paused["known_tokens"]
    assert arm.transport.report.read_text() == arm.transport.partial

    (root / "driver.stderr").rename(root / "first-driver.stderr")
    result, code = full.drive_scoped(arm, driver, setup, rules, resume=True)
    assert result is not None and code == 0 and not arm.stop, (result, code, arm.stop)
    assert result["outcome"] == "completed" and arm.gate.pending is None
    assert arm.gate.input + arm.gate.output - before_usage == result["known_tokens"]
    assert {path: file_hash(path) for path in protected} == protected
    records = durable_events(root, task["id"], driver_exited=True)
    assert records[:len(before)] == before and records[1:] == arm.events
    first, second = (event["run"] for event in records if event["kind"] == "run_started")
    assert second["resumed_from"] == first["id"] and second["baseline"] == paused["workspace_snapshot"]
    assert all(first[key] == second[key] for key in ("budget", "profile", "model", "granted_commands"))
    tools = list(structured.ledger_receipts(records))
    assert sum(i["call"]["tool"] == "submit_solution" and r["status"] == "ok" for i, r in tools) == 2
    assert sum(i["call"]["tool"] == "plan_change" and r["status"] == "ok" for i, r in tools) == 2
    assert [check["status"] for check in behavior.verification_receipts(records)
            if check["criterion"] == CHECK] == ["error", "ok"]
    verify_final_structure(records)
    candidate = root / "candidate.patch"
    candidate.write_bytes(patch(root / "repo"))
    return {
        "model": binding.model, "paused_outcome": paused["outcome"], "outcome": result["outcome"],
        "initial_requests": paused["steps"], "resumed_requests": result["steps"],
        "verified": sorted(check["criterion_id"] for check in result["verified_checks"]),
        "simulated_usage": {"input": arm.gate.input, "output": arm.gate.output},
        "patch_sha256": file_hash(candidate),
    }, candidate


def evaluate(configuration, output, *, restart=False):
    base, configuration_sha, frozen, _ = meter.check_plan(configuration)
    case, = (item for item in frozen["cases"] if item["id"] == "H3")
    driver, frozen_path, original_public, out = meter.find_inputs(dict(base["paths"], output=output))
    if out == Path(base["paths"]["output"]):
        raise ValueError("Use a separate directory for the offline refactor.")
    out.mkdir(mode=0o700)
    (out / "isolation-marker").write_text("Private sibling data.\n")
    public = install_public_fixture(original_public, out / "public")
    candidate = out / "candidate-driver"
    shutil.copyfile(driver, candidate)
    holdout.match_hash(candidate, base["inputs_sha256"]["driver"])
    candidate.chmod(0o500)
    setup = holdout.prepare_environment(out)
    plan = dict(base, case=case["id"], paths=dict(base["paths"], output=str(out), public=str(public)))
    assets = frozen_path.parent
    reference = behavior.reference_files(frozen, assets, case, out)
    reference_sha = case["sha256"]["reference.patch"]
    if restart:
        expected = pair.applied_tree(assets / "base.tar", frozen["tree"], case,
                                     assets / case["assets"] / "reference.patch", out)
        with ThreadPoolExecutor(max_workers=len(api.BINDINGS)) as pool:
            jobs = [pool.submit(resume_after_red, out / binding.model, binding, plan, frozen, case,
                                candidate, setup, reference) for binding in api.BINDINGS]
            recovered = [task.result() for task in jobs]
        assert all(pair.applied_tree(assets / "base.tar", frozen["tree"], case, patch, out) == expected
                   for _, patch in recovered)
        grade = holdout.grade(frozen, case, recovered[0][1], out / "recovery-grade",
                              dict(setup, private_root=assets))
        assert grade["passed"], grade
        write_json(out / "summary.json", {
            "case": case["id"], "candidate_sha256": file_hash(candidate),
            "configuration_sha256": configuration_sha, "fixture_sha256": file_hash(public),
            "reference_tree": expected, "model_service_requests": 0, "passed": True,
            "resumed": [row for row, _ in recovered], "independent": grade,
        })
        return
    with ThreadPoolExecutor(max_workers=len(api.BINDINGS)) as pool:
        trials = [pool.submit(run_arm, out / binding.model / label, binding, plan, frozen, case,
                              candidate, setup, reference, label == "declared")
                  for binding in api.BINDINGS for label in ("original", "declared")]
        results = [trial.result() for trial in trials]
    baseline, refactor = results[::2], results[1::2]
    for original, declared in zip(baseline, refactor, strict=True):
        for field in ("budget", "model", "profile", "baseline", "granted_commands"):
            assert original[0]["contract"][field] == declared[0]["contract"][field]
    expected = pair.applied_tree(assets / "base.tar", frozen["tree"], case,
                                 assets / case["assets"] / "reference.patch", out)
    assert all(pair.applied_tree(assets / "base.tar", frozen["tree"], case, path, out) == expected
               for _, path in refactor)
    settings = dict(setup, private_root=assets)
    report = {"case": case["id"], "candidate_sha256": file_hash(candidate),
              "configuration_sha256": configuration_sha, "runner_sha256": file_hash(Path(__file__)),
              "fixture_sha256": file_hash(public), "reference_patch_sha256": reference_sha,
              "reference_tree": expected, "model_service_requests": 0,
              "original": [record for record, _ in baseline], "declared": [record for record, _ in refactor]}
    write_json(out / "summary.json", report)
    with ThreadPoolExecutor(max_workers=2) as pool:
        original = pool.submit(holdout.grade, frozen, case, baseline[0][1], out / "baseline-grade", settings)
        declared = pool.submit(holdout.grade, frozen, case, refactor[0][1], out / "refactor-grade", settings)
        original_grade, refactor_grade = original.result(), declared.result()
    assert original_grade["build"] == original_grade["behavior"] == "passed"
    assert original_grade["structure"] is False and refactor_grade["passed"]
    report.update(original_independent=original_grade, declared_independent=refactor_grade, passed=True)
    write_json(out / "summary.json", report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--configuration", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--resume-at-structure-failure", action="store_true")
    args = parser.parse_args()
    os.umask(0o077)
    evaluate(args.configuration, args.output, restart=args.resume_at_structure_failure)


if __name__ == "__main__":
    main()
