"""Replay the three recorded GLM discovery calls and a Fake solution handoff."""
import argparse
import json
import os
from itertools import chain, count
from pathlib import Path
import time

import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from phase_c_solution import CAP, FROZEN_SHA256, LIMITS, PROFILE, load_freeze
from replay_c2_change_plan import tools
from replay_c2_solution import (
    COMMANDS, EVENT, GOOD, MAIN, MODEL, SQLITE, WORKSPACE, attest, continuation,
    finished, frozen_fixture,
)
from replay_stage_c import reply_for_sse

ARCHIVED_DRIVER = "52d0af0461a30f47f5a6507de80ecb12b6d4cf79556ab5a0a1e7ec41c2f4d0a0"
RECORDED = {
    1: {"tool": "list_files", "path": "null"},
    2: {"tool": "list_files", "path": '{"path": "."}'},
    3: {"tool": "run_command", "argv": ["ls", "-la"]},
}
ROOT_GUIDANCE = "Call list_files with {}"


def recorded_frames(root):
    manifest = json.loads((root / "manifest.json").read_bytes())
    assert (manifest["model"], manifest["profile"], manifest["freeze_sha256"],
            manifest["driver_sha256"]) == (phase.BINDING.model, PROFILE, FROZEN_SHA256, ARCHIVED_DRIVER)
    result = json.loads((root / "summary.json").read_bytes())["cases"][0]["arms"][0]
    assert result["outcome"] == "needs_input" and result["patch_bytes"] == 0
    receipts = result["requests"]
    assert [row["attempt"] for row in receipts] == list(RECORDED)
    assert all(row["terminal"] and row["fee_cny"] is not None for row in receipts)
    arm = root / "C2" / PROFILE
    return [(arm / f"response-{row['attempt']:02d}.sse").read_bytes() for row in receipts]


def successful_listing(arm):
    intent, result = list(finished(arm))[-1]
    assert intent["call"] == {"tool": "list_files", "path": None}
    assert result["status"] == "ok"
    _, data = result["output"].split("\n", 1)
    return json.loads(data)["paths"]


def turn_trace(events):
    turn = 0
    started = {}
    trace = []
    for event in events:
        if event["kind"] == "model_started":
            turn = event["attempt"]
        elif event["kind"] == "tool_started":
            intent = event["intent"]
            started[intent["execution_id"]] = (turn, intent)
        elif event["kind"] == "tool_finished":
            origin, intent = started[event["execution_id"]]
            trace.append((origin, intent, event["result"]))
    return trace


def discovery_trace(arm):
    trace = turn_trace(arm.events)
    archived = []
    for turn in RECORDED:
        matches = [(intent, result) for number, intent, result in trace if number == turn]
        (intent, result), = matches
        assert intent["call"] == RECORDED[turn]
        assert intent["effect"] == "read_only" and result["status"] == "error"
        assert ROOT_GUIDANCE in result["output"]
        archived.append({"round": turn, "call": intent["call"], "effect": intent["effect"],
                         "status": result["status"], "diagnostic": result["output"]})
    source_reads = [
        {"round": turn, "path": intent["call"]["path"], "sha256": result["file_read_sha256"]}
        for turn, intent, result in trace
        if intent["call"]["tool"] == "read_file" and result["status"] == "ok"
    ]
    accepted, handoff = [
        (turn, intent, result) for turn, intent, result in trace
        if intent["call"]["tool"] in ("submit_solution", "plan_change") and result["status"] == "ok"
    ][:2]
    turn, intent, result = handoff
    binding = intent["call"]["solution_step"]
    assert accepted[1]["call"]["tool"] == "submit_solution"
    assert json.loads(accepted[2]["output"])["solution_id"] == binding["solution_id"]
    assert intent.get("replay") is None and turn == accepted[0] and binding["step_id"] == "projection"
    assert source_reads and source_reads[0]["round"] < accepted[0]
    return {"archive": archived, "source_reads": source_reads,
            "solution_accepted_round": accepted[0],
            "automatic_handoff": {"round": turn, "step": binding["step_id"], "version": binding["version"]}}


def replay(config, driver, raw, output):
    history = recorded_frames(raw)
    phase.initialize(output, Path(config["cases"]["C2"]["source"]), frozen_fixture(config))
    wire = {}
    next_turn = count(len(history) + 1).__next__
    actions = {
        "core": [(EVENT, "pub enum Event"), (MODEL, "pub struct Usage")],
        "initial_cli": [(COMMANDS, "async fn dispatch_with_control"), (MAIN, "Status {")],
        "extra_cli": [(WORKSPACE, "pub fn discover("), (SQLITE, "pub fn open(")],
        "faulty": False,
    }

    def scripted_turns():
        yield tools(next_turn(), ("list_files", {}))
        assert EVENT in successful_listing(arm)
        yield from continuation(arm, wire, next_turn, actions)

    responses = chain(history, scripted_turns())
    recovered_feedback = []

    def fake(binding, request, destination, _remaining):
        wire["current"] = request.decode()
        if 1 <= len(arm.receipts) <= len(history):
            assert ROOT_GUIDANCE in wire["current"]
            recovered_feedback.append(len(arm.receipts) + 1)
        return reply_for_sse(binding, destination, next(responses))

    arm = phase.Arm(
        "C2", "discovery-recovery", output, LIMITS,
        phase.Gate(LIMITS, {"held_and_spent": api.D(0)}, currency_cap=CAP),
        time.monotonic() + LIMITS["seconds"], fake,
    )
    report, exit_code = phase.drive(arm, driver, judge.setup_from(config))
    assert exit_code == 0 and report is not None and report["outcome"] == "completed", (report, arm.stop)
    assert recovered_feedback == [2, 3, 4]
    assert not any(row.get("error") for row in arm.events if row["kind"] == "model_finished")
    assert all(result["status"] != "needs_approval" for _, result in finished(arm))
    repaired = attest(arm, GOOD)
    assert repaired["path_confirmed"]
    patch = judge.capture_patch(output / "repo", "C2")
    (output / "candidate.patch").write_bytes(patch)
    score = judge.grade("C2", config, judge.private_grading_root(config, "C2", "discovery-recovery"), patch)
    assert score["passed"], score
    checks = score["checks"]
    behavior = checks.pop("hidden_behavior")
    checks.update(behavior_passes=sum(behavior.values()), behavior_cases=len(behavior))
    return {"remote_requests": 0, "freeze_sha256": FROZEN_SHA256,
            "driver_sha256": api.digest(driver.read_bytes()),
            "archive_driver_sha256": ARCHIVED_DRIVER,
            "archived_sse_sha256": [api.digest(data) for data in history],
            "simulated_requests": len(arm.receipts) - len(history),
            "recovery_feedback_rounds": recovered_feedback, "outcome": report["outcome"],
            "patch_sha256": api.digest(patch), "independent": score, **discovery_trace(arm)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "driver", "archived", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    config = load_freeze(args.freeze)
    output = args.output.resolve()
    if output.parent != judge.setup_from(config)["private_root"].resolve():
        parser.error("Use a new directory under the frozen private root.")
    os.umask(0o077)
    report = replay(config, args.driver.resolve(strict=True), args.archived.resolve(strict=True), output)
    api.save_json(output / "summary.json", report)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
