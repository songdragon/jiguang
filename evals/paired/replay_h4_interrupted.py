"""Verify crash reconciliation and context compaction on the same frozen H4 task."""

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
import phase_a as api
import replay_h4_pair as h4
from replay_h4_window import WINDOW_TOKENS, prepare, window_checkpoint_in_request
from replay_holdout_behavior import drive_protected
from replay_holdout_recovery import INTERRUPT, RECOVER, durable_events, file_changes, window_reservations
from replay_structured_holdout import driver_for_boundary
from shared import file_hash, patch, read_json, write_json


CONFLICT_MARKER = b"\n// Local edit made while the test process was stopped.\n"
REMAINING_SOURCE = "crates/jiguang-platform/src/storage/artifacts.rs"
# The earlier page contains the frozen edit site, and the later page does not.
SOURCE_PAGE_SPLIT = 50
SOURCE_TAIL_END = 60


class ResumedExport(h4.ScriptedExport):
    recovered = None
    split_source = False
    refresh_source_tail = False

    def calls(self, request, payload):
        first_resumed = self.recovered is not None
        if first_resumed:
            assert self.recovered["path"].encode() in payload and self.recovered["after"].encode() in payload, (
                "The first resumed request must contain the recovered path and content version.",
            )
            self.recovered = None
        calls = super().calls(request, payload)
        if self.attempt == 2 and self.split_source:
            source, = (call for call in calls if call[1].get("path") == REMAINING_SOURCE)
            position = calls.index(source)
            name, args = source
            calls[position:position + 1] = [
                (name, dict(args, end_line=SOURCE_PAGE_SPLIT)),
                (name, dict(args, start_line=SOURCE_PAGE_SPLIT + 1)),
            ]
        if first_resumed and self.refresh_source_tail:
            assert self.attempt == 5 and calls[0][0] == "apply_patch"
            calls.append(("read_file", {"path": REMAINING_SOURCE, "start_line": SOURCE_PAGE_SPLIT + 1,
                                        "end_line": SOURCE_TAIL_END}))
        return calls


def checkpoints(root, events, recovered_seq):
    requests = [event for event in events if event["kind"] == "model_started"]
    result = []
    for event in events:
        if event["kind"] != "context_checkpointed" or event["seq"] <= recovered_seq:
            continue
        cut = event["checkpoint"]
        following = next((number for number, req in enumerate(requests, 1) if req["seq"] > event["seq"]), None)
        on_wire = following is not None and window_checkpoint_in_request(
            root / f"request-{following:02}.json", cut["through_exchange"]
        )
        result.append({"seq": event["seq"], "reason": cut["reason"], "through_exchange": cut["through_exchange"],
                       "global_request": following, "present_in_native_request": on_wire})
    return result


def validate_delivery(arm, task, report, records, opening, original_id, recovered, window_tokens):
    runs = [record["run"] for record in records if record["kind"] == "run_started"]
    first, resumed = runs
    assert resumed["resumed_from"] == first["id"] and resumed["task_revision"] == task["revision"]
    assert all(first[key] == resumed[key] for key in ("baseline", "model", "profile", "granted_commands", "budget"))
    assert first["budget"]["model_policy"]["window"]["context_tokens"] == window_tokens
    original, closed = [record["report"] for record in records if record["kind"] == "run_settled"]
    assert original["outcome"] == "interrupted" and closed == report and report["outcome"] == "completed"
    assert original["known_tokens"] + closed["known_tokens"] == arm.gate.input + arm.gate.output
    assert all(not item["unmeasured_requests"] and not item["token_budget_overrun"] for item in (original, closed))
    assert len(arm.receipts) == arm.gate.attempts and all(row["terminal"] for row in arm.receipts)
    proofs = {check["criterion_id"]: check["evidence"] for check in report["verified_checks"]}
    assert sorted(proofs) == sorted(h4.CHECKS)
    assert all(proof["before"] == proof["after"] == proof["isolated_input"] == report["workspace_snapshot"]
               and proof["exit_code"] == 0 for proof in proofs.values())
    named = proofs[h4.behavior.CHECK]["cargo_test"]
    assert named == {"name": h4.behavior.TEST, "status": "passed"}

    reconciliation, = [event for event in records[len(opening):]
                       if event["kind"] == "tool_finished" and event["reconciled"]]
    assert reconciliation["execution_id"] == original_id and reconciliation["result"]["status"] == "ok"
    first_resumed = next(event for event in records[len(opening):] if event["kind"] == "model_started")
    assert reconciliation["seq"] < first_resumed["seq"]
    changed = [change["path"] for event in records if event["kind"] == "tool_started"
               for change in file_changes(event["intent"])]
    assert changed.count(recovered["path"]) == 1 and sorted(changed) == sorted(arm.allowed_paths)
    assert file_hash(arm.root / "repo" / recovered["path"]) == recovered["after"]
    windows = checkpoints(arm.root, records, reconciliation["seq"])
    assert any(row["reason"] == "model_window" and row["present_in_native_request"] for row in windows)
    reservations = window_reservations(records)
    margin = min(window_tokens // 100, 8_192)
    assert all(r["input"] + r["output"] + margin <= window_tokens for r in reservations)
    return {"outcome": report["outcome"], "original_execution_id": original_id,
            "recovered_path": recovered["path"], "reconciled_before_model": True,
            "recovered_path_write_intents": changed.count(recovered["path"]),
            "file_write_intents": len(changed), "checkpoints": windows, "checks": sorted(proofs),
            "window_reservations": reservations, "tokens_accounted_by_run": [original["known_tokens"], closed["known_tokens"]]}


def change_remaining_source(root, actions):
    file = root / "repo" / REMAINING_SOURCE
    _, args = next(action for action in actions if action[0] == "apply_patch"
                   and action[1]["edits"][0]["path"] == REMAINING_SOURCE)
    before = file_hash(file)
    assert all(edit["expected_sha256"] == before for edit in args["edits"])
    file.write_bytes(file.read_bytes() + CONFLICT_MARKER)
    after = file_hash(file)
    for edit in args["edits"]:
        edit["expected_sha256"] = after
    return before, after


def refreshed_source_receipt(records, before, after):
    receipts = {event["execution_id"]: event for event in records if event["kind"] == "tool_finished"}
    read, = [event for event in records if event["kind"] == "tool_started" and not event["intent"].get("replay")
             and event["intent"]["call"]["tool"] == "read_file"
             and event["intent"]["call"]["path"] == REMAINING_SOURCE]
    receipt = receipts[read["intent"]["execution_id"]]
    first_edit = next(event for event in records if event["kind"] == "tool_started"
                      and any(change["path"] == REMAINING_SOURCE for change in file_changes(event["intent"])))
    edition, = file_changes(first_edit["intent"])
    assert receipt["result"]["status"] == "ok"
    assert receipt["result"]["file_read_sha256"] == edition["before"] == after != before
    assert receipt["seq"] < first_edit["seq"]
    return receipt["seq"]


def restored_source_pages(records):
    cut = next(index for index, event in enumerate(records)
               if event["kind"] == "context_checkpointed" and event["checkpoint"]["reason"] == "model_window")
    after_cut = records[cut + 1:]
    model = next(index for index, event in enumerate(after_cut) if event["kind"] == "model_started")
    local = after_cut[:model]
    receipts = {event["execution_id"] for event in local
                if event["kind"] == "tool_finished" and event["result"]["status"] == "ok"}
    pages = []
    for event in local:
        if event["kind"] == "tool_started":
            intent = event["intent"]
            call = intent["call"]
            if (not intent.get("replay") and intent["execution_id"] in receipts
                    and call["tool"] == "read_file" and call["path"] == REMAINING_SOURCE):
                pages.append([call["start_line"], call["end_line"]])
    return pages


def run_case(root, model, plan, frozen, case, criterion, driver, setup, actions, *, conflict=False,
             changed_source=False, split_source=False, refresh_source_tail=False):
    binding, = (binding for binding in api.BINDINGS if binding.model == model["model"])
    arm, task, rules, protected = h4.prepare_trial(root, binding, "jiguang", plan, frozen,
                                                   case, criterion, driver, setup, None)
    assets = Path(plan["paths"]["frozen"]).parent
    public = Path(plan["paths"]["public"]).parent
    window_tokens = model["window"]["context_tokens"]
    path = root / "case.json"
    fixture = read_json(path)
    fixture["context_window_tokens"] = window_tokens
    write_json(path, fixture)
    protected[path] = file_hash(path)
    arm.verifier = VerificationBroker(root, driver, setup, protected, (assets, public))
    arm.resolved_scope = True
    actions = deepcopy(actions) if changed_source else actions
    scripted = ResumedExport(arm, actions, criterion)
    scripted.split_source = split_source
    scripted.refresh_source_tail = refresh_source_tail
    arm.transport = scripted
    launch, launch_rules = driver_for_boundary(root, driver, INTERRUPT, rules)
    report, status = drive_protected(arm, launch, setup, launch_rules)
    assert status == 86 and report is None and arm.stop is None
    opening = durable_events(root, task["id"], driver_exited=True)
    assert opening[0]["kind"] == "task_created" and opening[1:] == arm.events
    assert not any(event["kind"] == "run_settled" for event in opening)
    assert opening[-1]["kind"] == "tool_started"
    intent = opening[-1]["intent"]
    recovered, = file_changes(intent)
    original_id = intent["execution_id"]
    written = root / "repo" / recovered["path"]
    assert file_hash(written) == recovered["after"] != recovered["before"]
    assert arm.gate.pending is None
    assert not any(event["kind"] == "tool_finished" and event["execution_id"] == original_id
                   for event in opening)
    assert arm.verifier.started and arm.gate.attempts == 4
    initial_count = arm.gate.attempts
    (root / "driver.stderr").rename(root / "initial.stderr")

    if conflict:
        expected = written.read_bytes() + CONFLICT_MARKER
        written.write_bytes(expected)
    else:
        scripted.recovered = recovered
    if changed_source:
        before, after = change_remaining_source(root, actions)
    launch, launch_rules = driver_for_boundary(root, driver, RECOVER, rules)
    report, status = drive_protected(arm, launch, setup, launch_rules)
    assert report is not None and status == 0 and arm.stop is None
    records = durable_events(root, task["id"], driver_exited=True)
    assert records[:len(opening)] == opening and records[1:] == arm.events
    assert all(file_hash(path) == digest for path, digest in protected.items())
    if conflict:
        resumed = records[len(opening):]
        assert report["outcome"] == "blocked" and written.read_bytes() == expected
        assert any(event["kind"] == "recovery_blocked" for event in resumed)
        assert not any(event["kind"] == "model_started" for event in resumed)
        assert arm.gate.attempts == initial_count and arm.gate.pending is None
        return {"model": binding.model, "outcome": "blocked", "external_edit_preserved": True,
                "initial_requests": initial_count, "resumed_requests": 0}, None

    evidence = validate_delivery(arm, task, report, records, opening, original_id, recovered, window_tokens)
    if split_source:
        evidence["restored_source_pages"] = restored_source_pages(records)
    if changed_source:
        receipt_seq = refreshed_source_receipt(records, before, after)
        assert (root / "repo" / REMAINING_SOURCE).read_bytes().endswith(CONFLICT_MARKER)
        evidence.update(changed_source=REMAINING_SOURCE, local_source_receipt_seq=receipt_seq,
                        external_edit_preserved=True, current_sha_used_for_edit=True)
    candidate = root / "candidate.patch"
    candidate.write_bytes(patch(root / "repo"))
    evidence.update(model=binding.model, initial_requests=initial_count,
                    resumed_requests=arm.gate.attempts - initial_count,
                    patch_sha256=file_hash(candidate), fixture_input_tokens=arm.gate.input,
                    fixture_output_tokens=arm.gate.output, trace="matched")
    return evidence, candidate


def evaluate(plan, frozen, case, criterion, *, verify_refresh=False, split_source=False,
             verify_partial_refresh=False):
    out = Path(plan["paths"]["output"])
    out.mkdir(mode=0o700)
    plan["fault_injection"] = {"positive_models": [row["model"] for row in plan["models"]],
                               "concurrent_edit_control": "glm-5.4", "boundary": INTERRUPT}
    split_source = split_source or verify_partial_refresh
    if verify_refresh or verify_partial_refresh:
        plan["fault_injection"]["changed_remaining_source_control"] = "glm-5.4"
    if split_source:
        plan["fault_injection"]["split_archived_source_at"] = SOURCE_PAGE_SPLIT
    if verify_partial_refresh:
        plan["fault_injection"]["refresh_tail_before_checkpoint"] = [SOURCE_PAGE_SPLIT + 1, SOURCE_TAIL_END]
    plan["runner_sha256"][Path(__file__).name] = file_hash(Path(__file__))
    digest = api.digest(meter.canonical(plan))
    write_json(out / "manifest.json", {"plan": plan, "sha256": digest})
    driver = out / "candidate-driver"
    shutil.copyfile(plan["paths"]["driver"], driver)
    holdout.match_hash(driver, plan["inputs_sha256"]["driver"])
    driver.chmod(0o500)
    setup = holdout.prepare_environment(out)
    assets = Path(plan["paths"]["frozen"]).parent
    actions, reference_sha = h4.reference_actions(frozen, case, assets, out, "reference")
    models = plan["models"]
    glm, = (model for model in models if model["model"] == "glm-5.4")
    with ThreadPoolExecutor(max_workers=len(models)) as pool:
        runs = [pool.submit(run_case, out / model["model"], model, plan, frozen, case, criterion,
                            driver, setup, actions, split_source=split_source,
                            refresh_source_tail=verify_partial_refresh) for model in models]
        conflict = pool.submit(run_case, out / "conflict", glm, plan, frozen, case, criterion,
                               driver, setup, actions, conflict=True, split_source=split_source)
        positive = [run.result() for run in runs]
        blocked, _ = conflict.result()
    summary = {"manifest_sha256": digest, "offline": True, "model_service_requests": 0,
               "positive": [row for row, _ in positive], "conflict": blocked}
    if verify_refresh or verify_partial_refresh:
        changed, _ = run_case(out / "changed-source", glm, plan, frozen, case, criterion, driver,
                              setup, actions, changed_source=True, split_source=verify_partial_refresh,
                              refresh_source_tail=verify_partial_refresh)
        assert all(row["resumed_requests"] == 4 for row, _ in positive) and changed["resumed_requests"] == 4
        summary["changed_remaining_source"] = changed
    meter.save_summary(out, summary)
    patches = {row["patch_sha256"] for row, _ in positive}
    assert len(patches) == 1
    candidate = positive[0][1]
    archive = assets / "base.tar"
    reference = h4.applied_tree(archive, frozen["tree"], case, assets / case["assets"] / "reference.patch", out)
    assert all(h4.applied_tree(archive, frozen["tree"], case, patch_file, out) == reference
               for _, patch_file in positive)
    grade = holdout.grade(frozen, case, candidate, out / "independent", {**setup, "private_root": assets})
    if verify_partial_refresh:
        summary["partial_refresh_passed"] = all(
            row["restored_source_pages"] == [[1, SOURCE_PAGE_SPLIT]] for row in [*summary["positive"], changed]
        )
    summary.update(reference_tree=reference, reference_patch_sha256=reference_sha,
                   independent=grade, passed=grade["passed"] and summary.get("partial_refresh_passed", True))
    meter.save_summary(out, summary)
    return summary["passed"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("configuration", "control", "output"):
        parser.add_argument(f"--{option}", required=True, type=Path)
    parser.add_argument("--candidate", type=Path, help="An alternate local build for this offline comparison.")
    parser.add_argument("--context-window-tokens", type=int, default=WINDOW_TOKENS)
    parser.add_argument("--verify-refreshed-source", action="store_true")
    parser.add_argument("--split-recovery-source", action="store_true",
                        help="Present the frozen edit site in an earlier page of the same file.")
    parser.add_argument("--verify-partial-source-refresh", action="store_true",
                        help="Refresh the tail before checkpointing and require recovery of the head only.")
    args = parser.parse_args()
    os.umask(0o077)
    plan, frozen, case, criterion = prepare(args.configuration, args.control.resolve(), args.output,
                                             window_tokens=args.context_window_tokens)
    if args.candidate:
        candidate = args.candidate.resolve(strict=True)
        plan["paths"]["driver"] = str(candidate)
        plan["inputs_sha256"]["driver"] = file_hash(candidate)
    passed = evaluate(plan, frozen, case, criterion, verify_refresh=args.verify_refreshed_source,
                      split_source=args.split_recovery_source,
                      verify_partial_refresh=args.verify_partial_source_refresh)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
