"""Exercise diagnostic-driven proposal repair against the frozen C2 without network requests."""
import argparse
from copy import deepcopy
from itertools import count
import json
import os
from pathlib import Path
import re
import time

import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from phase_c_solution import CAP, FROZEN_SHA256, LIMITS, load_freeze
from replay_c2_change_plan import tools
from replay_c2_discovery import turn_trace
from replay_c2_solution import COMMANDS, EVENT, FIXTURE, MAIN, MODEL, cli, finished, frozen_fixture, patch, projection, proposal, reads
from replay_c2_submission import (
    EXPECTED, FOCUSED_READS, REFERENCES, archive, first_write_proof, message_texts, rebind, rejection_message,
)
from replay_stage_c import reply_for_sse, synthetic_sse, tool_args

FIELD = re.compile(
    r"^(?:Previous model attempt failed: )?solution\.(evidence|steps)\[(\d+)\]\.(symbol|entrypoint): (.+)$",
    re.MULTILINE,
)
LITERAL = re.compile(r'\bL\d+ ("(?:[^"\\]|\\.)*")')


def repair(arguments, feedback, only=None):
    """Use one unambiguous replacement explicitly provided for a diagnosed field."""
    updated = deepcopy(arguments)
    edits = []
    for section, index, field, message in FIELD.findall(feedback):
        slot = f"solution.{section}[{index}].{field}"
        if only is not None and slot not in only:
            continue
        if (section, field) == ("evidence", "symbol"):
            candidates = [json.loads(value) for value in LITERAL.findall(message)]
        elif (section, field) == ("steps", "entrypoint") and "Entry-point candidates: " in message:
            candidates = json.loads(message.split("Entry-point candidates: ", 1)[1])
        else:
            continue
        if len(candidates) == 1:
            record = updated["solution"][section][int(index)]
            if candidates[0] == record[field]:
                continue
            record[field] = candidates[0]
            edits.append(slot)
    return updated, edits


def open_arm(config, root, name):
    phase.initialize(root, Path(config["cases"]["C2"]["source"]), frozen_fixture(config))
    return phase.Arm("C2", name, root, LIMITS,
                     phase.Gate(LIMITS, {"held_and_spent": api.D(0)}, currency_cap=CAP),
                     time.monotonic() + LIMITS["seconds"], None)


def drive_fake(config, driver, arm, script, inspect=None):
    request = {}
    responses = script(arm, count(1).__next__, lambda: request["text"])

    def fake(binding, body, destination, _remaining):
        wire = json.loads(body)
        request["text"] = "\n".join(message_texts(wire["messages"]))
        if inspect is not None:
            inspect(wire)
        return reply_for_sse(binding, destination, next(responses))

    arm.transport = fake
    report, code = phase.drive(arm, driver, judge.setup_from(config))
    assert code == 0 and report is not None, (report, code, arm.stop)
    return report["outcome"]


def last_error(arm):
    error = next(rejection_message(e) for e in reversed(arm.events) if e["kind"] == "model_finished")
    assert error
    return error


def assert_no_dispatch(arm):
    for intent, result in finished(arm):
        assert intent["call"]["tool"] != "plan_change"
        assert intent["call"]["tool"] != "submit_solution" or result["status"] != "ok"
        assert not isinstance(intent["effect"], dict), intent["call"]["tool"]


def recorded_failures(config, driver, root, raw):
    frames, archived_reads, proposals = archive(raw)
    archive_results = []
    partial = {}

    def script(arm, turn, request):
        receipt_ids = dict.fromkeys(item["read_execution_id"] for args in proposals.values()
                                   for item in args["solution"]["evidence"])
        calls = [(archived_reads[id_][0]["tool"],
                  {key: value for key, value in archived_reads[id_][0].items() if key != "tool"})
                 for id_ in receipt_ids]
        for start in range(0, len(calls), 4):
            yield tools(turn(), *calls[start:start + 4])
        for number, frame in frames.items():
            if number in proposals:
                rebind(proposals[number], archived_reads, arm)
                yield tools(turn(), ("submit_solution", proposals[number]))
            else:
                yield frame
            error = last_error(arm)
            assert all(part in error and part in request() for part in EXPECTED[number]), error
            if number in (11, 17):
                assert "solution.steps[0].entrypoint:" in error
                assert "solution.steps[0].entrypoint:" in request()
            archive_results.append({"archived_round": number, "sse_sha256": api.digest(frame),
                                    "feedback": error})
            if number == 11:
                updated, fields = repair(proposals[number], request(), only={"solution.evidence[2].symbol"})
                assert fields == ["solution.evidence[2].symbol"], fields
                yield tools(turn(), ("submit_solution", updated))
                after = last_error(arm)
                assert "solution.evidence[2].symbol:" not in after
                assert "solution.steps[0].entrypoint:" in after
                partial.update(fields=fields, remaining_feedback=after)
            # Each original rejection is sampled separately under the normal retry policy.
            yield tools(turn(), *reads(arm.root / "repo", FOCUSED_READS[number]))
        yield tools(turn(), ("request_input", {"message": "Archived proposals still need design corrections."}))

    arm = open_arm(config, root, "archived-local-repair")
    assert drive_fake(config, driver, arm, script) == "needs_input"
    assert_no_dispatch(arm)
    return {"failures": archive_results, "partial_repair": partial,
            "offline_requests": len(arm.receipts), "dispatched": False}


def corrupt_draft(arm, archived, scenario):
    _, draft = proposal(arm, REFERENCES, False, False)
    solution = draft["solution"]
    for item in solution["evidence"]:
        if item["path"] == MAIN and scenario != "stale":
            item["symbol"] = archived[11]["solution"]["evidence"][2]["symbol"]
        del item["path"], item["sha256"]
    if scenario != "stale":
        solution["steps"][0]["entrypoint"] = archived[17]["solution"]["steps"][0]["entrypoint"]
    if scenario == "cross_path":
        solution["evidence"][0]["path"] = MAIN
    if scenario == "ambiguous":
        solution["steps"][0]["paths"].append(MODEL)
    return draft


def finish_positive(arm, turn, request):
    repo = arm.root / "repo"
    assert "Current step projection" in request()
    yield tools(turn(), *projection(repo, False))
    assert "Current step cli" in request()
    yield tools(turn(), *cli(repo, (repo / COMMANDS).read_text(), False, False))
    yield tools(turn(), ("run_command", {"argv": ["cargo", "fmt", "--all"]}))
    yield tools(turn(), ("verify", {"criterion_id": "format"}))
    yield synthetic_sse([{"type": "text", "text": json.dumps(
        {"outcome": "finish", "message": "Implemented and verified the C2 budget export."})}])


def staged_case(config, driver, root, archived, scenario):
    arm = open_arm(config, root, scenario)
    report = {"fields": [], "rejections": []}

    def script(arm, turn, request):
        repo = arm.root / "repo"
        for group in (REFERENCES[:3], REFERENCES[3:]):
            yield tools(turn(), *reads(repo, group))
        draft = corrupt_draft(arm, archived, scenario)
        if scenario == "stale":
            # Simulate an external workspace edit between a valid read and submission.
            existing = repo / EVENT
            existing.write_bytes(existing.read_bytes() + b"\n")
            yield tools(turn(), ("submit_solution", draft))
            _, result = list(finished(arm))[-1]
            assert result["status"] == "error" and "changed" in result["output"]
            assert "changed" in request()
            report["rejections"].append(result["output"])
            yield tools(turn(), ("request_input", {"message": "The source version changed after read."}))
            return
        for attempt in range(7):
            yield tools(turn(), ("submit_solution", draft))
            if "Current step projection" in request():
                assert scenario == "guided" and attempt == 1
                yield from finish_positive(arm, turn, request)
                return
            error = last_error(arm)
            report["rejections"].append(error)
            if scenario in ("guided", "withheld_feedback", "unchanged"):
                assert all(field in error and field in request() for field in (
                    "solution.evidence[3].symbol:", "solution.steps[0].entrypoint:"))
            feedback = "" if scenario == "withheld_feedback" else request()
            if scenario != "unchanged":
                draft, edits = repair(draft, feedback)
                report["fields"].extend(edits)

    report["outcome"] = drive_fake(config, driver, arm, script)
    report["offline_requests"] = len(arm.receipts)
    if scenario != "guided":
        assert_no_dispatch(arm)
        assert report["outcome"] == ("needs_input" if scenario == "stale" else "progress_stalled")
        if scenario != "stale":
            report["rejections"].append(last_error(arm))
        if scenario == "stale":
            assert len(report["rejections"]) == 1
        else:
            assert 3 <= len(report["rejections"]) <= 7
        if scenario in ("withheld_feedback", "unchanged"):
            assert len(report["rejections"]) == 3 and not report["fields"]
            assert len(set(report["rejections"])) == 1
        if scenario == "cross_path":
            assert "solution.evidence[0].path:" in report["rejections"][0]
        if scenario == "ambiguous":
            assert f'Entry-point candidates: ["{EVENT}","{MODEL}"]' in report["rejections"][0]
            assert "solution.steps[0].entrypoint" not in report["fields"]
        return report
    assert report["outcome"] == "completed"
    assert report["fields"] == ["solution.evidence[3].symbol", "solution.steps[0].entrypoint"]
    acceptance = next(intent for intent, result in finished(arm)
                      if intent["call"]["tool"] == "submit_solution" and result["status"] == "ok")
    for bound in acceptance["call"]["solution"]["evidence"]:
        intent, result = next(pair for pair in finished(arm)
                              if pair[0]["execution_id"] == bound["read_execution_id"])
        assert (bound["path"], bound["sha256"]) == (intent["call"]["path"], result["file_read_sha256"])
    patch = judge.capture_patch(root / "repo", "C2")
    (root / "candidate.patch").write_bytes(patch)
    score = judge.grade("C2", config, judge.private_grading_root(config, "C2", "diagnostic-repair"), patch)
    assert score["passed"], score
    behavior = score["checks"].pop("hidden_behavior")
    score["checks"].update(behavior_passes=sum(behavior.values()), behavior_cases=len(behavior))
    return {**report, **first_write_proof(arm), "bound_receipts": len(acceptance["call"]["solution"]["evidence"]),
            "patch_sha256": api.digest(patch), "independent": score}



# Response digests from the redacted JG-0234 continuation receipt.
CONTINUATION_RESPONSES = {
    25: "72614b6ec41461d581303e6842d7fb5b7152738e2a233dc0a2ae5cbd17bb4931",
    26: "347ffc4d0b0dc05ad4c188cf84cdf9a00799aca713201416ba1eb2af69e1782d",
    27: "a3376b8521c49f0a4de3fc6ddae49b9a567663bc41e9674823a0b0a1267862d8",
}


def continuation_frames(root):
    run = root / "C2" / "baseline-v4"
    receipt = json.loads((root / "resume-summary.json").read_bytes())
    assert receipt["freeze_sha256"] == FROZEN_SHA256
    assert receipt["patch_bytes"] == 0 and receipt["cumulative_requests"] == 27
    frames = {}
    for row in receipt["requests"]:
        number = row["attempt"]
        frame = (run / f"response-{number:02d}.sse").read_bytes()
        assert row["terminal"] and api.digest(frame) == CONTINUATION_RESPONSES[number]
        frames[number] = frame
    assert set(frames) == {25, 26, 27}
    events = (json.loads(line) for line in (run / "events.jsonl").read_bytes().splitlines())
    prior_reads = {
        intent["execution_id"]: (intent["call"], result)
        for _, intent, result in turn_trace(events)
        if intent["call"]["tool"] == "read_file" and result["status"] == "ok"
    }
    return frames, prior_reads


def remap_known_receipts(arguments, prior_reads, arm):
    known = [entry for entry in arguments["solution"]["evidence"]
             if entry["read_execution_id"] in prior_reads]
    rebind({"solution": {"evidence": known}}, prior_reads, arm)


def scoped_receipt_repair(messages, call_id):
    for message in messages:
        for block in message["content"]:
            if not isinstance(block, dict) or block.get("tool_use_id") != call_id:
                continue
            assert block["is_error"]
            result = json.loads(block["content"])
            diagnostic, = [d for d in result["diagnostics"] if d["code"] == "receipt_scope_mismatch"]
            assert diagnostic["field"] == "solution.evidence[5].read_execution_id"
            source = diagnostic["source"]
            assert (source["path"], source["start_line"], source["end_line"]) == (MAIN, 82, 82)
            return source
    raise AssertionError("No call-bound source diagnosis reached the model")


def exact_continuation(config, driver, root, archived):
    frames, prior_reads = continuation_frames(archived)
    arm = open_arm(config, root, "exact-continuation")
    evidence = {}
    messages = {}

    def script(arm, turn, request):
        replica = [("read_file", {key: value for key, value in call.items() if key != "tool"})
                   for call, _ in prior_reads.values()]
        for start in range(0, len(replica), 4):
            yield tools(turn(), *replica[start:start + 4])
        for number in sorted(frames):
            proposal = tool_args(frames[number], "submit_solution")
            remap_known_receipts(proposal, prior_reads, arm)
            index = turn()
            yield tools(index, ("submit_solution", proposal))
            error = last_error(arm)
            assert all(line in request() for line in error.splitlines()[:8]), error
        frame = tools(index, ("submit_solution", proposal))
        original_id = next(
            block["id"] for line in frame.decode().splitlines() if line.startswith("data: ")
            for block in [json.loads(line[6:]).get("content_block", {})]
            if block.get("type") == "tool_use"
        )
        source = scoped_receipt_repair(messages["items"], original_id)
        fixed = proposal["solution"]["evidence"][5]
        assert fixed["symbol"] in source["source"] and fixed["read_execution_id"] != source["read_execution_id"]
        fixed["read_execution_id"] = source["read_execution_id"]
        evidence["locally_repaired_field"] = "solution.evidence[5].read_execution_id"
        evidence["source_line"] = source["start_line"]
        yield tools(turn(), ("submit_solution", proposal))
        assert "Current step S1" in request()
        repo = arm.root / "repo"
        fixture = (FIXTURE / "projection.rs").read_text()
        inline = "\n".join("    " + line if line else "" for line in fixture.splitlines())
        body = (repo / EVENT).read_text()
        body += "\nmod budget_projection {\n" + inline + "\n}\npub use budget_projection::budget_report;\n"
        yield tools(turn(), *patch(repo, {EVENT: body}))
        proof = first_write_proof(arm, step_id="S1")
        evidence.update(proof)
        yield tools(turn(), ("request_input", {"message": "Stop after the independently observed first write and compile."}))

    outcome = drive_fake(config, driver, arm, script, inspect=lambda wire: messages.update(items=wire["messages"]))
    assert outcome == "needs_input" and evidence["compile_exit"] == 0
    return {"outcome": outcome, "offline_requests": len(arm.receipts),
            "archived_response_27_sha256": api.digest(frames[27]), **evidence}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "driver", "archived", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--continuation", type=Path)
    args = parser.parse_args()
    config = load_freeze(args.freeze)
    output = args.output.resolve()
    if output.parent != judge.setup_from(config)["private_root"].resolve() or output.exists():
        parser.error("Use a new directory under the frozen private root.")
    os.umask(0o077)
    driver = args.driver.resolve(strict=True)
    _, _, archived = archive(args.archived)
    report = {"remote_requests": 0, "driver_sha256": api.digest(driver.read_bytes()),
              "freeze_sha256": FROZEN_SHA256}
    report["archived"] = recorded_failures(config, driver, output / "archived", args.archived)
    report["controls"] = {name: staged_case(config, driver, output / name, archived, name)
                          for name in ("withheld_feedback", "unchanged", "stale", "cross_path", "ambiguous")}
    report["guided"] = staged_case(config, driver, output / "guided", archived, "guided")
    if args.continuation:
        report["exact_continuation"] = exact_continuation(
            config, driver, output / "exact-continuation", args.continuation
        )
    api.save_json(output / "summary.json", report)


if __name__ == "__main__":
    main()
