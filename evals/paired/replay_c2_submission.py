"""Replay five archived C2 submission failures with a deterministic offline repair."""
import argparse
import json
import os
from itertools import count
from pathlib import Path
import time

import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from phase_c_solution import CAP, FROZEN_SHA256, LIMITS, PROFILE, load_freeze
from replay_c2_change_plan import tools
from replay_c2_discovery import turn_trace
from replay_c2_solution import (
    COMMANDS, EVENT, MAIN, MODEL, SQLITE, WORKSPACE, cli, finished,
    frozen_fixture, projection, proposal, reads,
)
from replay_stage_c import reply_for_sse, synthetic_sse, tool_args

ARCHIVED_DRIVER = "2ca9794692431bc68958ced82347c44a0044a0dfdab7077638ed88be97524c27"
ARCHIVED_RESPONSES = {
    11: "bcb87ee283355571d11bfa7b75dd694efe7cbebfe08639d59f6775efcb9b4362",
    17: "634869f88986c371727e0ec91a4cc90aa385f5a3022b6606557f4e056b436147",
    20: "825cd1f546e771d8a0dc0548f7419b5c86716422621095eada26cc98cf83435f",
    21: "343913c0e5c44215daf84d714352e1b973912d903791b4717e44a00e69e480b6",
    22: "3330a67e2f2a4c8413aebcdb4dd067a6dbec6e095b61abc930cdb4f206e6daa3",
}
EXPECTED = {
    11: ('solution.evidence[2].symbol:', 'L74', 'Status {'),
    17: ('solution.evidence[1].symbol:', 'L392', 'pub(crate) fn apply('),
    20: ('solution: Unknown', 'inside solution.steps[i]'),
    21: ('solution: Missing approach, evidence, steps',
         'solution.problem: Unknown "approach", "evidence", "steps"'),
    22: ('solution.evidence[8]: Unknown "reading_note"',),
}
REFERENCES = [
    (EVENT, "pub(crate) fn apply("), (MODEL, "pub struct Usage"),
    (COMMANDS, "async fn dispatch_with_control"), (MAIN, "Status {"),
    (WORKSPACE, "pub fn discover("), (SQLITE, "pub fn open("),
]
FOCUSED_READS = {
    11: [REFERENCES[3]], 17: [REFERENCES[0]], 20: [REFERENCES[1]],
    21: [REFERENCES[2]], 22: REFERENCES[4:],
}


def archive(root):
    manifest = json.loads((root / "manifest.json").read_bytes())
    assert (manifest["model"], manifest["profile"], manifest["freeze_sha256"],
            manifest["driver_sha256"]) == (phase.BINDING.model, PROFILE, FROZEN_SHA256, ARCHIVED_DRIVER)
    original = json.loads((root / "summary.json").read_bytes())["cases"][0]["arms"][0]
    assert original["patch_bytes"] == 0
    raw = root / "C2" / PROFILE
    frames = {round_no: (raw / f"response-{round_no:02d}.sse").read_bytes() for round_no in EXPECTED}
    rows = {row["attempt"]: row for row in original["requests"]}
    for round_no, data in frames.items():
        row = rows[round_no]
        assert row["terminal"] and ARCHIVED_RESPONSES[round_no] == api.digest(data)
    events = (json.loads(line) for line in (raw / "events.jsonl").read_bytes().splitlines())
    archived_reads = {intent["execution_id"]: (intent["call"], result)
                      for _, intent, result in turn_trace(events)
                      if intent["call"]["tool"] == "read_file" and result["status"] == "ok"}
    proposals = {round_no: tool_args(frames[round_no], "submit_solution") for round_no in (11, 17)}
    return frames, archived_reads, proposals


def same_read_preview(archived, current):
    if current["output"] == archived["output"]:
        return True
    # Legacy byte truncation may include part of a line. The paginated read
    # retains the same complete lines and reports the omitted line as next.
    page = current.get("file_read_page")
    if archived.get("file_read_page") or not page:
        return False
    marker = "\n[preview truncated]"
    old_text = archived["output"]
    new_text = current["output"]
    if not old_text.endswith(marker) or not new_text.endswith(marker):
        return False
    prefix, newline, partial = old_text.removesuffix(marker).rpartition("\n")
    number, separator, _ = partial.partition(" | ")
    return (bool(separator) and number.isascii() and number.isdecimal()
            and int(number) == page.get("next_start_line")
            and new_text.removesuffix(marker) == prefix + newline)


def rebind(arguments, archived_reads, arm):
    current = [(intent, result) for intent, result in finished(arm)
               if intent["call"]["tool"] == "read_file" and result["status"] == "ok"]
    for item in arguments["solution"]["evidence"]:
        original_call, original_result = archived_reads[item["read_execution_id"]]
        intent = next((intent for intent, result in current
                       if intent["call"] == original_call
                       and result["file_read_sha256"] == original_result["file_read_sha256"]
                       and same_read_preview(original_result, result)), None)
        if intent is None:
            raise ValueError(f"No matching source receipt for archived read {original_call!r}")
        item["read_execution_id"] = intent["execution_id"]


def first_write_proof(arm, step_id="projection"):
    trace = turn_trace(arm.events)
    accepted_round, _, accepted = next(row for row in trace if
        row[1]["call"]["tool"] == "submit_solution" and row[2]["status"] == "ok")
    plan_round, plan, plan_result = next(row for row in trace if row[1]["call"]["tool"] == "plan_change")
    binding = plan["call"]["solution_step"]
    assert plan_round == accepted_round and plan_result["status"] == "ok" and plan.get("replay") is None
    assert binding["solution_id"] == json.loads(accepted["output"])["solution_id"]
    assert binding["step_id"] == step_id
    write_round, write, _ = next(row for row in trace if
        isinstance(row[1]["effect"], dict) and row[2]["status"] == "ok"
        and any(change["before"] != change["after"] for change in row[1]["effect"].get("files", [])))
    check_round, _, check = next(row for row in trace if
        row[1]["call"] == {"tool": "verify", "criterion_id": "compile"})
    proof = check["verification_evidence"]
    assert accepted_round < write_round == check_round
    assert check["status"] == "ok" and proof["exit_code"] == 0 and proof["before"] == proof["after"]
    assert proof["before"] != json.loads(plan_result["output"])
    assert any(change["path"] == EVENT and change["before"] != change["after"]
               for change in write["effect"]["files"])
    return {"solution_accepted_round": accepted_round, "automatic_handoff_round": plan_round,
            "step": binding["step_id"], "first_effective_write_round": write_round,
            "compile_round": check_round, "compile_exit": proof["exit_code"],
            "verified_snapshot": proof["before"]["fingerprint"]}


def rejection_message(event):
    """Unpack a call-specific refusal, with compatibility for old evidence."""
    if event.get("tool_rejection"):
        return "\n".join(
            f"{issue['field']}: {issue['message']}" if issue["field"] else issue["message"]
            for call in event["tool_rejection"]["batch"]["calls"]
            for issue in call["diagnostics"]
        )
    return (event.get("error") or {}).get("message")


def message_texts(value):
    if isinstance(value, str):
        if value.startswith("{"):
            try:
                payload = json.loads(value)
            except ValueError:
                pass
            else:
                if isinstance(payload, dict) and "status" in payload and "output" in payload:
                    yield payload["output"]
                    return
        yield value
    elif isinstance(value, dict):
        for child in value.values():
            yield from message_texts(child)
    elif isinstance(value, list):
        for child in value:
            yield from message_texts(child)


def replay(config, driver, raw, output):
    frames, archived_reads, proposals = archive(raw)
    phase.initialize(output, Path(config["cases"]["C2"]["source"]), frozen_fixture(config))
    repo = output / "repo"
    wire = {}
    recovered = []
    next_turn = count(1).__next__

    def scripted():
        by_id = dict.fromkeys(item["read_execution_id"] for args in proposals.values()
                              for item in args["solution"]["evidence"])
        recorded = [archived_reads[id_][0] for id_ in by_id]
        calls = [(call["tool"], {k: v for k, v in call.items() if k != "tool"}) for call in recorded]
        for offset in range(0, len(calls), 4):
            yield tools(next_turn(), *calls[offset:offset + 4])
        for round_no, frame in frames.items():
            attempt = next_turn()
            if round_no in proposals:
                args = proposals[round_no]
                rebind(args, archived_reads, arm)
                yield tools(attempt, ("submit_solution", args))
            else:
                yield frame
            error = next(rejection_message(event) for event in reversed(arm.events)
                         if event["kind"] == "model_finished")
            assert all(part in error and part in wire["current"] for part in EXPECTED[round_no]), error
            recovered.append({"archived_round": round_no, "replay_attempt": attempt,
                              "response_sha256": api.digest(frame), "feedback": error})
            # Keep failures isolated without widening the existing consecutive-error policy.
            # Each response to the error is an allowed read useful to the corrected proposal.
            yield tools(next_turn(), *reads(repo, FOCUSED_READS[round_no]))
        yield tools(next_turn(), proposal(arm, REFERENCES, False, False))
        assert "Current step projection" in wire["current"]
        yield tools(next_turn(), *projection(repo, False))
        assert "Current step cli" in wire["current"]
        yield tools(next_turn(), *cli(repo, (repo / COMMANDS).read_text(), False, False))
        yield tools(next_turn(), ("run_command", {"argv": ["cargo", "fmt", "--all"]}))
        yield tools(next_turn(), ("verify", {"criterion_id": "format"}))
        yield synthetic_sse([{"type": "text", "text": json.dumps(
            {"outcome": "finish", "message": "Implemented and verified the C2 budget export."})}])

    responses = scripted()

    def fake(binding, request, destination, _remaining):
        wire["current"] = "\n".join(message_texts(json.loads(request)["messages"]))
        return reply_for_sse(binding, destination, next(responses))

    arm = phase.Arm("C2", "submission-recovery", output, LIMITS,
                    phase.Gate(LIMITS, {"held_and_spent": api.D(0)}, currency_cap=CAP),
                    time.monotonic() + LIMITS["seconds"], fake)
    report, code = phase.drive(arm, driver, judge.setup_from(config))
    assert code == 0 and report is not None and report["outcome"] == "completed", (report, arm.stop)
    assert len(recovered) == len(EXPECTED)
    assert all(result["status"] != "needs_approval" for _, result in finished(arm))
    patch = judge.capture_patch(repo, "C2")
    (output / "candidate.patch").write_bytes(patch)
    score = judge.grade("C2", config, judge.private_grading_root(config, "C2", "submission-recovery"), patch)
    assert score["passed"], score
    checks = score["checks"]
    behavior = checks.pop("hidden_behavior")
    checks.update(behavior_passes=sum(behavior.values()), behavior_cases=len(behavior))
    return {"remote_requests": 0, "driver_sha256": api.digest(driver.read_bytes()),
            "freeze_sha256": FROZEN_SHA256, "archived_driver_sha256": ARCHIVED_DRIVER,
            "failures": recovered, "offline_model_requests": len(arm.receipts),
            "outcome": report["outcome"], "independent": score, "patch_sha256": api.digest(patch),
            **first_write_proof(arm)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "driver", "archived", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    config = load_freeze(args.freeze)
    output = args.output.resolve()
    if output.parent != judge.setup_from(config)["private_root"].resolve() or output.exists():
        parser.error("Use a new directory under the frozen private root.")
    os.umask(0o077)
    report = replay(config, args.driver.resolve(strict=True), args.archived.resolve(strict=True), output)
    api.save_json(output / "summary.json", report)


if __name__ == "__main__":
    main()
