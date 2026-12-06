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
from replay_c2_solution import COMMANDS, EVENT, MAIN, MODEL, cli, finished, frozen_fixture, projection, proposal, reads
from replay_c2_submission import (
    EXPECTED, FOCUSED_READS, REFERENCES, archive, first_write_proof, message_texts, rebind,
)
from replay_stage_c import reply_for_sse, synthetic_sse

FIELD = re.compile(
    r"^(?:Previous model attempt failed: )?solution\.(evidence|steps)\[(\d+)\]\.(symbol|entrypoint): (.+)$",
    re.MULTILINE,
)
LITERAL = re.compile(r'\bL\d+ ("(?:[^"\\]|\\.)*")')


def repair(arguments, feedback):
    """Use one unambiguous replacement explicitly provided for a diagnosed field."""
    updated = deepcopy(arguments)
    edits = []
    for section, index, field, message in FIELD.findall(feedback):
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
            edits.append(f"solution.{section}[{index}].{field}")
    return updated, edits


def open_arm(config, root, name):
    phase.initialize(root, Path(config["cases"]["C2"]["source"]), frozen_fixture(config))
    return phase.Arm("C2", name, root, LIMITS,
                     phase.Gate(LIMITS, {"held_and_spent": api.D(0)}, currency_cap=CAP),
                     time.monotonic() + LIMITS["seconds"], None)


def drive_fake(config, driver, arm, script):
    request = {}
    responses = script(arm, count(1).__next__, lambda: request["text"])

    def fake(binding, body, destination, _remaining):
        request["text"] = "\n".join(message_texts(json.loads(body)["messages"]))
        return reply_for_sse(binding, destination, next(responses))

    arm.transport = fake
    report, code = phase.drive(arm, driver, judge.setup_from(config))
    assert code == 0 and report is not None, (report, code, arm.stop)
    return report["outcome"]


def last_error(arm):
    error = next(e["error"] for e in reversed(arm.events) if e["kind"] == "model_finished")
    assert error["kind"] == "invalid_output", error
    return error["message"]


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
                updated, fields = repair(proposals[number], request())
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
        for attempt in range(3):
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
        assert report["outcome"] == ("needs_input" if scenario == "stale" else "failed")
        if scenario != "stale":
            report["rejections"].append(last_error(arm))
        assert len(report["rejections"]) == (1 if scenario == "stale" else 3)
        if scenario in ("withheld_feedback", "unchanged"):
            assert not report["fields"] and len(set(report["rejections"])) == 1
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
    driver = args.driver.resolve(strict=True)
    _, _, archived = archive(args.archived)
    report = {"remote_requests": 0, "driver_sha256": api.digest(driver.read_bytes()),
              "freeze_sha256": FROZEN_SHA256}
    report["archived"] = recorded_failures(config, driver, output / "archived", args.archived)
    report["controls"] = {name: staged_case(config, driver, output / name, archived, name)
                          for name in ("withheld_feedback", "unchanged", "stale", "cross_path", "ambiguous")}
    report["guided"] = staged_case(config, driver, output / "guided", archived, "guided")
    api.save_json(output / "summary.json", report)


if __name__ == "__main__":
    main()
