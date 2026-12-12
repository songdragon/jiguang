"""Crash and recover a frozen multi-file task using real tools and local native replies."""

import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import sqlite3
import time

import holdout
import metered_c2 as meter
import offline_c2_wire as wire
import phase_a as api
import phase_c as phase
from replay_holdout_pair import LIMITS, HoldoutArm, prepare_arm, reference_actions
from replay_stage_c import reply_for_sse
from shared import file_hash, patch, read_json, runtime, write_json


@dataclass(frozen=True)
class PathSpec:
    name: str
    initial: str
    resumed: str
    window: int | None = None
    concurrent_edit: bool = False


SOL = "gpt-6.2-sol"
FLASH = "deepseek-flash"
GLM = "glm-5.4"
CASES = (
    PathSpec("sol", SOL, SOL),
    PathSpec("flash", FLASH, FLASH),
    PathSpec("glm", GLM, GLM),
    PathSpec("switch-with-pressure", SOL, FLASH, window=16_000),
    PathSpec("concurrent-edit", GLM, GLM, concurrent_edit=True),
)
INTERRUPT = "--interrupt-before-write-receipt"
RECOVER = "--recover-interrupted"
USER_EDIT = b"\n// Concurrent editor's local change.\n"


def durable_events(root, task_id, *, driver_exited=False):
    database, = (root / "state").glob("*/tasks.sqlite3")
    # A closed writer can remove its WAL and shared-memory files. A stable
    # database with no WAL can be read without asking SQLite to recreate them.
    closed_without_wal = driver_exited and not database.with_name(database.name + "-wal").exists()
    suffix = "?mode=ro&immutable=1" if closed_without_wal else "?mode=ro"
    with sqlite3.connect(database.as_uri() + suffix, uri=True) as connection:
        rows = connection.execute("SELECT envelope FROM events WHERE task_id = ? ORDER BY seq", (task_id,))
        return [json.loads(row[0]) for row in rows]


def file_changes(intent):
    effect = intent["effect"]
    return effect.get("files", []) if isinstance(effect, dict) else []


def native_reply(binding, request, events, destination, label, number, calls):
    blocks = [
        {"type": "tool_use", "name": name, "input": args, "id": f"{label}_{number}_{index}"}
        for index, (name, args) in enumerate(calls)
    ] or [{"type": "text", "text": json.dumps({"outcome": "finish", "message": "Verified and complete."})}]
    output = (len(api.wire(blocks)) + 1) // 2
    output_key = "max_output_tokens" if binding.responses else "max_tokens"
    assert 0 < output <= request[output_key]
    latest = next(row for row in reversed(events) if row["kind"] == "model_started")
    usage = {"input_tokens": latest["token_reservation"]["input"]["tokens"], "output_tokens": output}
    return reply_for_sse(binding, destination, wire.recorded_reply(
        binding, blocks, number, usage, (request.get("thinking") or {}).get("type") == "enabled",
    ))


def reading(path):
    return ("read_file", {"path": path, "start_line": 1, "end_line": 500})


def first_transport(actions, events):
    paths = list(dict.fromkeys(edit["path"] for name, args in actions if name == "apply_patch"
                              for edit in args["edits"]))
    batches = iter([[reading(path) for path in paths], [actions[0]]])
    number = 0

    def respond(binding, payload, destination, _remaining):
        nonlocal number
        number += 1
        request = json.loads(payload)
        wire.inspect_native_history(request, binding)
        calls = next(batches)
        for name, args in calls:
            if name == "apply_patch":
                assert all(edit["expected_sha256"].encode() in payload for edit in args["edits"])
        return native_reply(binding, request, events, destination, "initial", number, calls)

    return respond


def resume_transport(actions, events, changed_model, recovered):
    pending = iter(actions[1:])
    current = next(pending, None)
    number, attempts_to_read = 0, set()
    observed = {"first_request_has_recovered_sha": False, "focused_rereads": 0}

    def respond(binding, payload, destination, _remaining):
        nonlocal number, current
        number += 1
        request = json.loads(payload)
        pairs, _ = wire.inspect_native_history(request, binding)
        scopes = [entry for entry in events if entry["kind"] == "tool_finished" and entry["reconciled"]]
        assert len(scopes) == 1 and scopes[0]["result"]["status"] == "ok"
        if number == 1:
            if changed_model:
                assert pairs == 0 and b"initial_" not in payload
            observed["first_request_has_recovered_sha"] = recovered["after"].encode() in payload
            assert recovered["path"].encode() in payload
            assert observed["first_request_has_recovered_sha"], "Recovery omitted the confirmed version."
        if current is not None:
            name, args = current
            unseen = [
                edit["path"] for edit in args["edits"]
                if edit["expected_sha256"].encode() not in payload
            ] if name == "apply_patch" else []
            if unseen:
                assert not attempts_to_read.intersection(unseen), "Source digest was not recovered."
                attempts_to_read.update(unseen)
                observed["focused_rereads"] += len(unseen)
                calls = [reading(path) for path in dict.fromkeys(unseen)]
            else:
                calls = [current]
                current = next(pending, None)
        else:
            latest = next((
                entry for entry in reversed(events)
                if entry["kind"] == "tool_finished" and entry["result"].get("verification_evidence")
            ), None)
            if latest is None:
                calls = [("verify", {"criterion_id": "public-build"})]
            else:
                assert latest["result"]["status"] == "ok"
                calls = []
        return native_reply(binding, request, events, destination, "resume", number, calls)

    return respond, observed


def assert_crash(root, task, arm):
    records = durable_events(root, task["id"])
    assert records[-1]["kind"] == "tool_started"
    assert not any(row["kind"] == "run_settled" for row in records)
    assert not arm.gate.pending and arm.gate.attempts == 2
    file, = file_changes(records[-1]["intent"])
    start = records[-1]["intent"]["execution_id"]
    assert file_hash(root / "repo" / file["path"]) == file["after"] != file["before"]
    assert not any(row.get("execution_id") == start for row in records if row["kind"] == "tool_finished")
    return records, file


def window_reservations(events):
    window = None
    recorded = []
    for row in events:
        if row["kind"] == "run_started":
            window = row["run"]["budget"]["model_policy"]["window"]
        elif row["kind"] == "model_started":
            reservation = row["token_reservation"]
            inp, out = reservation["input"]["tokens"], reservation["output_tokens"]
            assert inp <= (window["input_tokens"] or window["context_tokens"])
            assert out <= window["output_tokens"]
            assert inp + out <= window["context_tokens"]
            recorded.append({"input": inp, "output": out, "window": window["context_tokens"]})
    return recorded


def validate_resume(spec, root, task, result, restart, crashed, recovered, initial_count):
    records = durable_events(root, task["id"])
    assert records[:len(crashed)] == crashed
    new_events = records[len(crashed):]
    assert new_events == restart.events
    first, resumed = [row["run"] for row in records if row["kind"] == "run_started"]
    assert first["model"]["model"] == spec.initial and resumed["model"]["model"] == spec.resumed
    assert resumed["resumed_from"] == first["id"]
    assert resumed["baseline"] == first["baseline"]
    assert first["task_revision"] == resumed["task_revision"] == task["revision"]
    assert first["profile"] == resumed["profile"] and first["granted_commands"] == resumed["granted_commands"]
    assert first["budget"]["task_tokens"] == resumed["budget"]["task_tokens"]
    interrupted, final = [row["report"] for row in records if row["kind"] == "run_settled"]
    assert interrupted["outcome"] == "interrupted" and final == result
    assert interrupted["known_tokens"] + final["known_tokens"] == restart.gate.input + restart.gate.output
    assert not restart.gate.pending and result["token_budget_overrun"] == 0
    assert restart.gate.input + restart.gate.output <= first["budget"]["task_tokens"]
    changes = [change for row in records if row["kind"] == "tool_started"
               for change in file_changes(row["intent"])]
    touched = [change["path"] for change in changes]
    assert touched.count(recovered["path"]) == 1
    assert len(touched) == len(set(touched))
    checkpoints = [row["checkpoint"]["reason"] for row in new_events if row["kind"] == "context_checkpointed"]
    if spec.window is not None:
        assert "model_window" in checkpoints
    if spec.concurrent_edit:
        assert result["outcome"] == "blocked"
        assert any(row["kind"] == "recovery_blocked" for row in new_events)
        assert not any(row["kind"] == "model_started" for row in new_events)
        assert restart.gate.attempts == initial_count
        assert (root / "repo" / recovered["path"]).read_bytes().endswith(USER_EDIT)
        assert touched == [recovered["path"]]
    else:
        restored, = [idx for idx, row in enumerate(new_events)
                     if row["kind"] == "tool_finished" and row["reconciled"]]
        turn = next(idx for idx, row in enumerate(new_events) if row["kind"] == "model_started")
        assert restored < turn
        assert (new_events[restored]["execution_id"] == crashed[-1]["intent"]["execution_id"]
                and new_events[restored]["result"]["status"] == "ok")
        assert result["outcome"] == "completed" and not result["missing_criteria"]
        verified, = result["verified_checks"]
        evidence = verified["evidence"]
        assert evidence["before"] == evidence["after"] == result["workspace_snapshot"]
        assert len(touched) == 4
    return {
        "path": spec.name, "initial_model": spec.initial, "resumed_model": spec.resumed,
        "initial_requests": initial_count, "resumed_requests": restart.gate.attempts - initial_count,
        "outcome": result["outcome"], "checkpoint_reasons": checkpoints, "write_intents": len(touched),
        "recovered_without_rewrite": not spec.concurrent_edit,
        "verified_criteria": [check["criterion_id"] for check in result["verified_checks"]],
        "worktree_edit_preserved": spec.concurrent_edit,
        "fixture_input_tokens": restart.gate.input, "fixture_output_tokens": restart.gate.output,
        "accounted_tokens_by_run": [interrupted["known_tokens"], final["known_tokens"]],
        "window": resumed["budget"]["model_policy"]["window"],
        "window_reservations": window_reservations(records),
    }


def replay(spec, root, frozen, assets, case, setup, driver, actions, patch_hash):
    binding = wire.MODELS[spec.initial]
    task = prepare_arm(root, frozen, assets, case, binding, "full", setup)
    fixture = read_json(root / "case.json")
    fixture["minimal"] = False
    write_json(root / "case.json", fixture)
    deadline = time.monotonic() + LIMITS["seconds"]
    allowed = frozenset(case["paths"])
    gate = meter.Gate(binding, api.D("100"), LIMITS)
    initial_events = []
    initial = HoldoutArm(case["id"], spec.name + "/initial", root, LIMITS, gate, deadline,
                         transport=first_transport(actions, initial_events), binding=binding,
                         events=initial_events, allowed_paths=allowed)
    report, status = phase.drive(initial, driver, setup, driver_args=(INTERRUPT,))
    assert report is None and status == 86 and initial.stop == "driver_stopped_without_report", (report, status)
    crashed, recovered = assert_crash(root, task, initial)
    initial_count = gate.attempts
    (root / "driver.stderr").rename(root / "initial.stderr")
    if spec.concurrent_edit:
        path = root / "repo" / recovered["path"]
        path.write_bytes(path.read_bytes() + USER_EDIT)
    fixture["model"] = spec.resumed
    fixture["context_window_tokens"] = spec.window
    write_json(root / "case.json", fixture)
    binding = wire.MODELS[spec.resumed]
    assert gate.binding.currency == binding.currency
    gate.binding = binding
    events = []
    transport, observation = resume_transport(actions, events, spec.initial != spec.resumed, recovered)

    def deny_request(*_args):
        raise AssertionError("Unresolved workspace conflict reached the model.")

    restart = HoldoutArm(case["id"], spec.name + "/resume", root, LIMITS, gate, deadline,
                         transport=deny_request if spec.concurrent_edit else transport,
                         binding=binding, events=events, allowed_paths=allowed)
    result, status = phase.drive(restart, driver, setup, driver_args=(RECOVER,))
    assert result is not None and status == 0 and restart.stop is None, (result, status, restart.stop)
    summary = validate_resume(spec, root, task, result, restart, crashed, recovered, initial_count)
    summary.update(observation)
    candidate = root / "candidate.patch"
    candidate.write_bytes(patch(root / "repo"))
    summary["patch_sha256"] = file_hash(candidate)
    if not spec.concurrent_edit:
        assert summary["patch_sha256"] == patch_hash
    return summary, candidate


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("manifest", "driver", "output"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--driver-sha256", required=True)
    args = parser.parse_args()
    manifest, driver, out = (path.resolve() for path in (args.manifest, args.driver, args.output))
    assets = manifest.parent
    if out.is_relative_to(holdout.HERE.parent.parent) or out.is_relative_to(assets):
        parser.error("Use a new private output directory outside the source and frozen assets.")
    frozen = holdout.load_frozen(manifest, args.manifest_sha256)
    holdout.match_hash(driver, args.driver_sha256)
    if runtime(holdout.HERE) != frozen["runtime"]:
        raise ValueError("The installed toolchain or OS differs from the frozen runtime.")
    os.umask(0o077)
    out.mkdir(mode=0o700)
    (out / "isolation-marker").write_text("Private sibling data.\n")
    case, = (case for case in frozen["cases"] if case["id"] == "H2")
    actions, expected = reference_actions(frozen, case, assets, out, "reference")
    setup = holdout.prepare_environment(out)
    result = {"manifest_sha256": args.manifest_sha256, "archive_sha256": frozen["archive_sha256"],
              "driver_sha256": args.driver_sha256, "provider_requests": 0, "case": case["id"],
              "tree": frozen["tree"], "limits": LIMITS, "runs": [], "passed": False}
    reference = None
    for spec in CASES:
        row, candidate = replay(spec, out / spec.name, frozen, assets, case, setup, driver, actions, expected)
        result["runs"].append(row)
        if row["patch_sha256"] == expected:
            reference = candidate
        write_json(out / "summary.json", result)
    assert reference is not None
    grade = holdout.grade(frozen, case, reference, out / "independent-grade", {**setup, "private_root": assets})
    assert grade["passed"]
    result.update(independent=grade, passed=True)
    write_json(out / "summary.json", result)


if __name__ == "__main__":
    main()
