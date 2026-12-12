"""Resume private C2 snapshots at the two observed closeout failure boundaries."""

import argparse
import json
import os
from pathlib import Path
import shutil
import sqlite3
import time

import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from phase_c_solution import FROZEN_SHA256, LIMITS, load_freeze
from replay_c2_change_plan import tools
from replay_c2_submission import message_texts
from replay_stage_c import decode, reply_for_sse, synthetic_sse, tool_args


def prepare_prefix(archive, root, boundary, rows):
    shutil.copytree(archive / "repo", root / "repo", symlinks=True)
    # Patch capture stages the archive after settlement. Restore the recorded
    # base index in the copy without changing the already-written files.
    judge.git(root / "repo", "reset", "--mixed", "HEAD")
    shutil.copy2(archive / "case.json", root / "case.json")
    state, = (archive / "state").glob("*/tasks.sqlite3")
    destination = root / "state" / api.digest(os.fsencode((root / "repo").resolve()))
    shutil.copytree(state.parent, destination, symlinks=True)
    tail = rows[-1]
    assert tail["kind"] == "run_settled"
    snapshot = tail["report"]["workspace_snapshot"]
    prefix = [row for row in rows if row["seq"] <= boundary and row["run_id"] == tail["run_id"]]
    # Close the prefix at an observed, settled tool boundary. The workspace is
    # unchanged between these boundaries and the archived terminal snapshot.
    assert not any(row["kind"] == "tool_started"
                   and isinstance(row["intent"]["effect"], dict)
                   for row in rows if row["seq"] > boundary)
    close = dict(tail, seq=boundary + 1, report=dict(tail["report"],
        outcome="interrupted", workspace_snapshot=snapshot,
        steps=sum(row["kind"] == "model_started" for row in prefix),
        tools=sum(row["kind"] == "tool_started" for row in prefix),
        known_tokens=sum(sum(row["usage"][key] for key in ("input_tokens", "output_tokens"))
                         for row in prefix if row["kind"] == "model_finished" and row.get("usage")),
        message="Offline replay boundary."))
    with sqlite3.connect(destination / "tasks.sqlite3") as db:
        assert db.execute("SELECT MAX(seq) FROM events").fetchone() == (tail["seq"],)
        db.execute("DELETE FROM events WHERE task_id=? AND seq>?", (tail["task_id"], boundary))
        db.execute("INSERT INTO events (task_id,seq,envelope) VALUES (?,?,?)",
                   (tail["task_id"], close["seq"], json.dumps(close)))
        db.execute("UPDATE tasks SET version=? WHERE id=?", (close["seq"], tail["task_id"]))


def recorded_frames(archive, evidence):
    paths = {}
    for number in (29, 30):
        receipt, = [row for row in evidence["requests"] if row["attempt"] == number]
        data = (archive / f"response-{number:02d}.sse").read_bytes()
        assert api.digest(data) == receipt["response_sha256"]
        paths[number] = data
    return paths


def corrected_submission(frames, request, events):
    proposal = tool_args(frames[30], "submit_solution")
    rejection = next(row["tool_rejection"] for row in reversed(events)
                     if row["kind"] == "model_finished" and row.get("tool_rejection"))
    diagnostics = rejection["batch"]["calls"][0]["diagnostics"]
    fields = {item["field"] for item in diagnostics}
    assert fields == {
        "solution.problem.expected", "solution.problem.constraints", "solution.steps[0].covers",
        "solution.revision_of.receipt_ids[1]", "solution.revision_of.receipt_ids[2]",
        "solution.evidence[2].read_execution_id", "solution.evidence[3].read_execution_id",
        "solution.evidence[4].read_execution_id",
    }, fields
    text = "\n".join(message_texts(request["messages"]))
    for field in fields:
        assert field in text
    contract = text.split("Problem contract: ", 1)[1].splitlines()[0]
    current = json.loads(contract)
    solution = proposal["solution"]
    for field in ("expected", "constraints"):
        solution["problem"][field] = current[field]
    # The original step is a CLI behavior check, so preserve that intent using
    # the original accepted CLI outcome instead of the rejected new ID.
    outcome, = [item["id"] for item in current["expected"] if item["id"] == "flag"]
    solution["steps"][0]["covers"] = [outcome]
    receipts = solution["revision_of"]["receipt_ids"]
    solution["revision_of"]["receipt_ids"] = [
        receipt for index, receipt in enumerate(receipts)
        if f"solution.revision_of.receipt_ids[{index}]" not in fields
    ]
    step_ids = {ref for step in solution["steps"] for ref in step["evidence_ids"]}
    revision_ids = set(solution["revision_of"]["receipt_ids"])
    retained = []
    for index, evidence in enumerate(solution["evidence"]):
        if f"solution.evidence[{index}].read_execution_id" not in fields:
            retained.append(evidence)
        else:
            assert evidence["id"] not in step_ids and evidence["read_execution_id"] not in revision_ids
    solution["evidence"] = retained
    return proposal, sorted(fields)


def repair_behavior_fixture(root, request):
    text = "\n".join(message_texts(request["messages"]))
    assert "budget_json_reports_every_run_without_disturbing_legacy_status" in text
    path = "crates/jiguang-cli/tests/smoke.rs"
    current = (root / "repo" / path).read_bytes()
    if "This task already has passing checks on the current workspace" in text:
        old = '    let resumed = cli().args(["resume"]).output().unwrap();'
        new = ('    std::fs::write(fixture.dir.path().join("repo/budget-test.txt"), "next run\\n").unwrap();\n'
               + old)
    else:
        assert "The fake model script ran out of turns" in text
        old = r'[{"action":"finish","message":"done"}]'
        new = ('[{"action":"tool","call":{"tool":"verify","criterion_id":"check-1"}},'
               '{"action":"finish","message":"done"}]')
    assert current.count(old.encode()) == 1
    return "apply_patch", {"edits": [
        {"path": path, "old": old, "new": new, "expected_sha256": api.digest(current)},
    ]}


def checks_observed(events):
    calls = {row["intent"]["execution_id"]: row["intent"]["call"] for row in events
             if row["kind"] == "tool_started"}
    return [
        {"criterion": calls[row["execution_id"]].get("criterion_id", "workspace-tests"),
         "exit_code": row["result"]["verification_evidence"]["exit_code"]}
        for row in events if row["kind"] == "tool_finished"
        and row["result"].get("verification_evidence")
    ]


def run_prefix(args, config, rows, frames, boundary, name):
    root = args.output / name
    prepare_prefix(args.archive, root, boundary, rows)
    observations = {}
    counter = iter(range(1, 12))

    def fake(binding, wire, destination, _remaining):
        number = next(counter)
        request = json.loads(wire)
        if name == "closeout":
            start = next(row for row in arm.events if row["kind"] == "model_started")
            verify, = [row for row in arm.events if row["kind"] == "tool_started"
                       and row["intent"]["call"] == {"tool": "verify", "criterion_id": "format"}]
            assert verify["seq"] < start["seq"]
            assert all(row["intent"]["call"]["tool"] != "run_command"
                       for row in arm.events if row["kind"] == "tool_started")
            observations["dispatch_before_model"] = True
            data = tools(number, ("request_input", {"message": "Offline format dispatch observed."}))
        elif number == 1:
            # Keep the recorded model output. Actual usage from a different
            # request body is not a receipt for this counterfactual request.
            data = synthetic_sse(decode(binding, frames[30]).output)
        elif number == 2:
            start = next(row for row in reversed(arm.events) if row["kind"] == "model_started")
            rejection = next(row for row in reversed(arm.events)
                             if row["kind"] == "model_finished" and row.get("tool_rejection"))
            assert start["tool_recovery_batch"] == f"rejected:{rejection['seq']}"
            proposal, fields = corrected_submission(frames, request, arm.events)
            observations["locally_corrected_fields"] = fields
            data = tools(number, ("submit_solution", proposal))
        elif number == 3:
            assert "Current step S3" in "\n".join(message_texts(request["messages"]))
            data = tools(number, ("apply_patch", tool_args(frames[29], "apply_patch")))
        elif number in (4, 5):
            data = tools(number, repair_behavior_fixture(root, request))
        elif number == 6:
            assert {"criterion": "workspace-tests", "exit_code": 0} in checks_observed(arm.events)
            data = tools(number, ("run_command", {"argv": ["cargo", "fmt", "--all"]}))
        else:
            data = synthetic_sse([{"type": "text", "text": json.dumps(
                {"outcome": "finish", "message": "Verified the revised behavior and formatting."})}])
        return reply_for_sse(binding, destination, data)

    gate = phase.Gate(LIMITS, {"held_and_spent": api.D(0)})
    arm = phase.Arm("C2", name, root, LIMITS, gate, time.monotonic() + LIMITS["seconds"], fake)
    report, status = phase.drive(arm, args.driver, judge.setup_from(config), ("--resume-ledger",))
    expected = "completed" if name == "revision" else "needs_input"
    assert status == 0 and report is not None and report["outcome"] == expected, (
        status, report, arm.stop,
    )
    return results(config, root, name, boundary, arm.events, observations)


def results(config, root, name, boundary, events, observations):
    report = events[-1]["report"]
    proof = phase.event_metrics(events)
    if name == "revision":
        assert proof["writes"] == 3, proof
        checks = checks_observed(events)
        assert [row["exit_code"] for row in checks if row["criterion"] == "workspace-tests"][:3] == [101, 101, 0]
        # The S3 writes invalidate the first format failure. The runtime must
        # check the newly verified snapshot before the granted formatter runs.
        assert [row["exit_code"] for row in checks if row["criterion"] == "format"] == [1, 1, 0]
        verified = {check["criterion_id"]: check["evidence"] for check in report["verified_checks"]}
        assert set(verified) == {"compile", "format"}
        assert all(evidence["before"] == evidence["after"] == report["workspace_snapshot"]
                   for evidence in verified.values())
        patch = judge.capture_patch(root / "repo", "C2")
        grade = judge.grade("C2", config, judge.private_grading_root(config, "C2", "closeout-revision"), patch)
        observations.update(checks=checks, independent=grade)
    return dict(observations, outcome=report["outcome"], prefix_event=boundary,
                requests=report["steps"], **proof)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("archive", "freeze", "driver", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    for name in ("archive", "driver", "output"):
        setattr(args, name, getattr(args, name).resolve())
    config = load_freeze(args.freeze)
    if args.output.parent != judge.setup_from(config)["private_root"].resolve():
        parser.error("Use a new directory in the pinned private root.")
    os.umask(0o077)
    evidence = json.loads((Path(__file__).resolve().parents[2] /
        "docs/tasks/JG-0235-tool-validation-recovery/evidence/glm-c2-continuation.json").read_bytes())
    rows = [json.loads(line) for line in (args.archive / "events.jsonl").read_bytes().splitlines()]
    frames = recorded_frames(args.archive, evidence)
    args.output.mkdir()
    report = {
        "remote_requests": 0, "freeze_sha256": FROZEN_SHA256,
        "driver_sha256": api.digest(args.driver.read_bytes()),
        "closeout": run_prefix(args, config, rows, frames, 192, "closeout"),
        "revision": run_prefix(args, config, rows, frames, 206, "revision"),
    }
    api.save_json(args.output / "summary.json", report)


if __name__ == "__main__":
    main()
