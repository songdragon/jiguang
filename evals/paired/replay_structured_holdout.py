"""Exercise an active solution across a real write interruption and behavior repair."""

import argparse
from dataclasses import dataclass, replace
import json
import os
from pathlib import Path
import re
import shlex
import time

import holdout
import metered_c2 as meter
import offline_c2_wire as wire
import phase_a as api
import phase_c as phase
import replay_holdout_behavior as behavior
from replay_holdout_pair import LIMITS, prepare_arm, reference_actions, require_scope
from replay_holdout_recovery import (
    FLASH, GLM, INTERRUPT, RECOVER, SOL, durable_events, file_changes, native_reply,
    reading, window_reservations,
)
from shared import file_hash, patch, read_json, runtime, write_json


CASE = "H2"
PROFILE = "baseline-v4"
STEP = "cursor-boundary"


@dataclass(frozen=True)
class Route:
    initial: str
    resume: str
    resume_window: int | None = None
    initial_window: int | None = None
    separate_reads: bool = False


ROUTES = {
    "same": Route(GLM, GLM),
    "pressure": Route(GLM, GLM, initial_window=34_000),
    "switch": Route(SOL, FLASH, resume_window=24_000),
}


def selected_paths(actions):
    paths = []
    for name, args in actions:
        assert name == "apply_patch"
        candidates = {edit["path"] for edit in args["edits"]}
        assert len(candidates) == 1
        paths.append(next(iter(candidates)))
    assert len(paths) == 4 and len(set(paths)) == len(paths)
    return paths


def source_anchors(actions, paths):
    anchors = []
    for path, (_, args) in zip(paths, actions, strict=True):
        content = args["edits"][0]["old"]
        symbol = next(line.strip() for line in content.splitlines()
                      if 8 <= len(line.strip()) <= 120 and any(char.isalpha() for char in line))
        anchors.append((path, symbol))
    return anchors


def ledger_receipts(events):
    intents = {row["intent"]["execution_id"]: row["intent"] for row in events
               if row["kind"] == "tool_started"}
    return [(intents[row["execution_id"]], row["result"])
            for row in events if row["kind"] == "tool_finished"]


def proposal(events, anchors, payload):
    observed = {(intent["call"]["path"], result["file_read_sha256"]): (intent, result)
                for intent, result in ledger_receipts(events)
                if intent["call"]["tool"] == "read_file" and result["status"] == "ok"}
    references = []
    for path, symbol in anchors:
        intent, result = next((intent, result) for (name, _), (intent, result) in observed.items()
                              if name == path and symbol in result["output"])
        execution_id = intent["execution_id"]
        assert execution_id.encode() in payload
        assert result["file_read_sha256"].encode() in payload
        references.append({
            "id": f"source-{len(references) + 1}", "read_execution_id": execution_id,
            "symbol": symbol, "finding": "This source anchors a boundary of the paging change.",
        })
    paths = [path for path, _ in anchors]
    return {"solution": {
        "problem": {
            "current": "Task paging does not carry a stable continuation across the CLI and store.",
            "expected": [{"id": "continuation", "observation": behavior.REQUIREMENTS[CASE]}],
            "constraints": [],
        },
        "evidence": references,
        "approach": {
            "flow": "Connect the CLI cursor argument to ordered storage paging and return the next cursor.",
            "invariants": ["Continuation uses the same complete ordering key as listing."],
            "failure_handling": "Preserve ordinary listing and report malformed continuation input.",
        },
        "steps": [{
            "id": STEP, "covers": ["continuation"], "behavior": behavior.REQUIREMENTS[CASE],
            "entrypoint": paths[0], "paths": paths, "required_edits": paths,
            "evidence_ids": [ref["id"] for ref in references],
            "criterion_id": "public-build", "behavior_check": {
                "kind": "registered", "criterion_id": behavior.CHECK,
                "expected_signal": "The frozen public named behavior test actually runs and passes.",
            },
        }],
    }}


def check_opening(events, intent):
    receipts = ledger_receipts(events)
    (submitted, result), = [(i, r) for i, r in receipts if i["call"]["tool"] == "submit_solution"]
    assert result["status"] == "ok", result["output"]
    acceptance = json.loads(result["output"])
    assert acceptance["solution_id"] == submitted["execution_id"] and acceptance["version"] == 1
    (planned, result), = [(i, r) for i, r in receipts if i["call"]["tool"] == "plan_change"]
    assert result["status"] == "ok"
    assert planned["call"]["solution_step"] == {
        "solution_id": submitted["execution_id"], "version": 1, "step_id": STEP,
        "task_revision": 1,
    }
    assert not behavior.verification_receipts(events)
    assert intent["call"]["tool"] == "apply_patch"


def checked_reply(binding, request, events, destination, label, number, calls, allowed):
    reply, status, elapsed = native_reply(binding, request, events, destination, label, number, calls)
    if len(calls) == 1 and calls[0][0] == "submit_solution":
        items = (list(phase.responses_calls(reply.output)) if binding.responses else
                 [(block.get("name"), block.get("input")) for block in reply.output
                  if block.get("type") == "tool_use"])
        assert items == calls
        step, = calls[0][1]["solution"]["steps"]
        assert set(step["paths"]) == set(step["required_edits"]) <= allowed
        assert step["entrypoint"] in step["paths"]
    else:
        require_scope(reply, binding, allowed)
    return reply, status, elapsed


def presented_strings(value):
    if isinstance(value, dict):
        for member in value.values():
            yield from presented_strings(member)
    elif isinstance(value, list):
        for member in value:
            yield from presented_strings(member)
    elif isinstance(value, str):
        yield re.sub(r"(?m)^\d+ \| ", "", value)
        # Compact requests can wrap JSON observations under a plain-text heading.
        for line in value.splitlines():
            line = line.lstrip()
            if not line.startswith(("{", "[")):
                continue
            try:
                nested, _ = json.JSONDecoder().raw_decode(line)
            except ValueError:
                continue
            yield from presented_strings(nested)


def missing_edit_sources(request, action):
    _, args = action
    visible = list(presented_strings(request))
    return [edit for edit in args["edits"]
            if not any(edit["expected_sha256"] in text for text in visible)
            or not any(edit["old"].strip("\n") in text for text in visible)]


def focused_source_reads(repo, edits, already_read):
    by_version = {}
    for edit in edits:
        key = edit["path"], edit["expected_sha256"]
        by_version.setdefault(key, []).append(edit["old"])
    calls = []
    for (path, digest), fragments in by_version.items():
        source = (repo / path).read_bytes()
        assert api.digest(source) == digest
        text = source.decode()
        ranges = []
        for old in fragments:
            assert text.count(old) == 1
            start = text[:text.index(old)].count("\n") + 1
            ranges.append((start, start + old.rstrip("\n").count("\n")))
        first = min(start for start, _ in ranges)
        last = max(end for _, end in ranges)
        # Keep all ranges needed for one patch in one tool-call batch. A narrow
        # window can archive one read while the model is asking for another.
        if last - first < 120:
            ranges = [(first, last)]
        for start, end in dict.fromkeys(ranges):
            assert end - start < 120
            key = (path, digest, start, end)
            assert key not in already_read, "The target source is still absent after a focused read."
            already_read.add(key)
            first_line = max(1, start - 2, end - 119)
            calls.append(("read_file", {"path": path, "start_line": first_line, "end_line": end}))
    return calls


def first_transport(repo, actions, anchors, events, allowed, separate_reads):
    call_index = 0
    reread = set()

    def respond(binding, payload, destination, _remaining):
        nonlocal call_index
        call_index += 1
        request = json.loads(payload)
        wire.inspect_native_history(request, binding)
        if call_index == 1:
            calls = [reading(path) for path, _ in anchors]
        elif call_index == 2:
            assert any(tool["name"] == "submit_solution" for tool in request["tools"])
            calls = [("submit_solution", proposal(events, anchors, payload))]
        else:
            assert f"Current step {STEP}".encode() in payload
            assert not behavior.verification_receipts(events)
            action = actions[0]
            calls = edit_or_read(repo, request, action, reread, separate_reads)
            assert file_hash(repo / anchors[0][0]) == actions[0][1]["edits"][0]["expected_sha256"]
        return checked_reply(binding, request, events, destination, "initial", call_index, calls, allowed)

    return respond


def edit_or_read(repo, request, action, reread, separate_reads):
    missing = missing_edit_sources(request, action)
    if not missing:
        return [action]
    # Exercise runners that inspect one missing range per model turn.
    edits = missing[:1] if separate_reads else action[1]["edits"]
    return focused_source_reads(repo, edits, reread)


def active_diagnostic(payload, failure):
    return (failure["criterion"] == behavior.CHECK and failure["status"] == "error"
            and failure["named"] == {"name": behavior.TEST, "status": "not_passed"}
            and behavior.MARKER in payload)


class RemainingStep:
    def __init__(self, repo, actions, expected, events, recovered, separate_reads):
        self.repo = repo
        self.actions = iter(actions[1:])
        self.next_action = next(self.actions)
        self.expected = expected
        self.events = events
        self.recovered = recovered
        self.separate_reads = separate_reads
        self.reread = set()
        self.sent_repair = False

    def reply(self, request, payload):
        if self.next_action is not None:
            assert f"Current step {STEP}".encode() in payload
            assert not behavior.verification_receipts(self.events)
            calls = self.edit_or_read(request, self.next_action)
            if calls[0][0] == "apply_patch":
                self.next_action = next(self.actions, None)
            return calls
        actual = behavior.verification_receipts(self.events)
        if self.sent_repair:
            assert len(actual) >= 2 and actual[-1]["criterion"] == behavior.CHECK
            assert actual[-1]["named"] == {"name": behavior.TEST, "status": "passed"}
            return []
        assert actual and active_diagnostic(payload, actual[-1]), (actual, "no named behavior failure")
        repair = behavior.repair_calls(self.repo, self.expected, payload)
        action, = repair
        calls = self.edit_or_read(request, action)
        self.sent_repair = calls[0][0] == "apply_patch"
        return calls

    def edit_or_read(self, request, action):
        return edit_or_read(self.repo, request, action, self.reread, self.separate_reads)


def resume_transport(step, route, events, original_id, allowed):
    count = 0

    def respond(binding, payload, destination, _remaining):
        nonlocal count
        count += 1
        request = json.loads(payload)
        pairs, _ = wire.inspect_native_history(request, binding)
        if count == 1:
            restored, = [row for row in events if row["kind"] == "tool_finished" and row["reconciled"]]
            assert restored["execution_id"] == original_id and restored["result"]["status"] == "ok"
            assert step.recovered["after"].encode() in payload
            if route.initial != route.resume:
                assert pairs == 0 and b"offline_reasoning_" not in payload and b"initial_3_0" not in payload
        calls = step.reply(request, payload)
        return checked_reply(binding, request, events, destination, "resume", count, calls, allowed)

    return respond


def driver_for_boundary(root, driver, mode, rules):
    # drive_protected installs one sandbox. The small launcher only supplies the
    # fault-injection argument and stays outside the candidate checkout.
    launch = root / f"launch-{mode.removeprefix('--')}"
    launch.write_text(f'#!/bin/sh\nexec {shlex.quote(str(driver))} "$1" {shlex.quote(mode)}\n')
    launch.chmod(0o500)
    rules += f" (allow file-read-data (literal {json.dumps(str(driver))}))"
    rules += f" (deny file-write* (literal {json.dumps(str(launch))}))"
    return launch, rules


def validate_result(root, task, result, beginning, ending, gate, first_count, route, paths):
    called = beginning + ending
    assert durable_events(root, task["id"]) == called
    assert result["outcome"] == "completed" and not result["missing_criteria"]
    assert gate.pending is None and not result["token_budget_overrun"]
    assert sum(row["report"]["known_tokens"] for row in called if row["kind"] == "run_settled") == gate.input + gate.output
    verified = {item["criterion_id"]: item["evidence"] for item in result["verified_checks"]}
    assert verified.keys() == {"public-build", behavior.CHECK}
    assert all(proof["before"] == proof["after"] == result["workspace_snapshot"] for proof in verified.values())

    writes = [change["path"] for row in called if row["kind"] == "tool_started"
              for change in file_changes(row["intent"])]
    assert writes[:len(paths)] == paths and writes.count(paths[0]) == 1
    assert len(writes) > len(paths), "A behavior repair must actually write."
    checks = behavior.verification_receipts(called)
    assert [(item["criterion"], item["status"]) for item in checks] == [
        ("public-build", "ok"), (behavior.CHECK, "error"),
        ("public-build", "ok"), (behavior.CHECK, "ok"),
    ]
    checkpoints = [row["checkpoint"]["reason"] for row in called if row["kind"] == "context_checkpointed"]
    if route.resume_window is not None or route.initial_window is not None:
        assert "model_window" in checkpoints
    return {
        "initial_model": route.initial, "resumed_model": route.resume, "profile": PROFILE,
        "initial_requests": first_count, "resumed_requests": gate.attempts - first_count,
        "fixture_input_tokens": gate.input, "fixture_output_tokens": gate.output,
        "original_write_replayed": False, "changed_files_before_repair": len(paths),
        "outcome": result["outcome"], "verification": checks, "checkpoints": checkpoints,
        "window_reservations": window_reservations(called),
    }


def run(root, driver, frozen, case, public, assets, actions, expected, route, setup):
    binding = wire.MODELS[route.initial]
    task = prepare_arm(root, frozen, assets, case, binding, "full", setup)
    probe, exclude, rules = behavior.public_inputs(case, public, root)
    behavior.confirm_protection(root, setup, probe, exclude, rules)
    protected = {path: file_hash(path) for path in (probe, exclude)}
    behavior.store_public_criterion(root, task, case["package"], CASE)
    fixture = read_json(root / "case.json")
    fixture.update(profile=PROFILE, minimal=False, context_window_tokens=route.initial_window)
    write_json(root / "case.json", fixture)
    paths = selected_paths(actions)
    anchors = source_anchors(actions, paths)
    allowed = frozenset(case["paths"])
    deadline = time.monotonic() + LIMITS["seconds"]
    gate = meter.Gate(binding, api.D("100"), LIMITS)
    opening = phase.Arm(CASE, "initial", root, LIMITS, gate, deadline, binding=binding)
    opening.transport = first_transport(
        root / "repo", actions, anchors, opening.events, allowed, route.separate_reads,
    )
    launch, launch_rules = driver_for_boundary(root, driver, INTERRUPT, rules)
    report, status = behavior.drive_protected(opening, launch, setup, launch_rules)
    assert report is None and status == 86
    durable_opening = durable_events(root, task["id"])
    assert durable_opening[0]["kind"] == "task_created" and durable_opening[1:] == opening.events
    assert durable_opening[-1]["kind"] == "tool_started"
    intent = durable_opening[-1]["intent"]
    check_opening(durable_opening, intent)
    recovered, = file_changes(intent)
    assert recovered["path"] == paths[0] and recovered["after"] != recovered["before"]
    assert file_hash(root / "repo" / paths[0]) == recovered["after"] and gate.pending is None
    first_count = gate.attempts
    (root / "driver.stderr").rename(root / "initial.stderr")

    fixture.update(model=route.resume, context_window_tokens=route.resume_window)
    write_json(root / "case.json", fixture)
    binding = wire.MODELS[route.resume]
    assert gate.binding.currency == binding.currency
    gate.binding = binding
    restart = phase.Arm(CASE, "resume", root, LIMITS, gate, deadline, binding=binding)
    step = RemainingStep(root / "repo", actions, expected, restart.events, recovered, route.separate_reads)
    restart.transport = resume_transport(step, route, restart.events, intent["execution_id"], allowed)
    launch, launch_rules = driver_for_boundary(root, driver, RECOVER, rules)
    result, status = behavior.drive_protected(restart, launch, setup, launch_rules)
    assert status == 0 and result is not None and step.sent_repair, (status, result)
    summary = validate_result(root, task, result, durable_opening, restart.events, gate,
                              first_count, route, paths)
    assert all(file_hash(path) == file_digest for path, file_digest in protected.items())
    candidate = root / "candidate.patch"
    candidate.write_bytes(patch(root / "repo"))
    summary["patch_sha256"] = file_hash(candidate)
    summary["focused_source_rereads"] = len(step.reread)
    return summary, candidate


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("manifest", "public", "driver", "output"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    for name in ("manifest", "public", "driver"):
        parser.add_argument(f"--{name}-sha256", required=True)
    parser.add_argument("--route", choices=ROUTES, action="append", required=True)
    parser.add_argument("--separate-reads", action="store_true",
                        help="Request one missing source range per model turn before writing.")
    args = parser.parse_args()
    manifest, public, driver, out = (path.resolve() for path in (args.manifest, args.public, args.driver, args.output))
    assets = manifest.parent
    if any(out.is_relative_to(path) for path in (holdout.HERE.parent.parent, assets, public.parent)):
        parser.error("Use a new private output directory outside the source and frozen assets.")
    frozen = holdout.load_frozen(manifest, args.manifest_sha256)
    holdout.match_hash(driver, args.driver_sha256)
    holdout.match_hash(public, args.public_sha256)
    inputs = read_json(public)
    assert inputs["holdout_manifest_sha256"] == args.manifest_sha256
    holdout.match_hash(Path(behavior.__file__), inputs["runner_sha256"])
    holdout.match_hash(public.parent / f"{CASE}.rs", inputs["assets"][f"{CASE}.rs"])
    assert runtime(holdout.HERE) == frozen["runtime"]
    case, = (case for case in frozen["cases"] if case["id"] == CASE)
    # The sandbox prevents children from resolving the caller's source directory.
    os.chdir("/")
    os.umask(0o077)
    out.mkdir(mode=0o700)
    (out / "isolation-marker").write_text("Private sibling data.\n")
    setup = holdout.prepare_environment(out)
    actions, bad = reference_actions(frozen, case, assets, out, "mutant")
    expected = behavior.reference_files(frozen, assets, case, out)
    report = {"case": CASE, "passed": False, "manifest_sha256": args.manifest_sha256,
              "public_sha256": args.public_sha256, "driver_sha256": args.driver_sha256,
              "mutant_patch_sha256": bad, "runs": {}, "provider_requests": 0}
    for name in dict.fromkeys(args.route):
        route = replace(ROUTES[name], separate_reads=args.separate_reads)
        result, candidate = run(out / name, driver, frozen, case, public, assets, actions, expected,
                                route, setup)
        assert result["patch_sha256"] == case["sha256"]["reference.patch"]
        report["runs"][name] = result
        write_json(out / "summary.json", report)
    report["independent"] = holdout.grade(frozen, case, candidate, out / "independent",
                                         {**setup, "private_root": assets})
    report["passed"] = report["independent"]["passed"]
    write_json(out / "summary.json", report)
    if not report["passed"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
