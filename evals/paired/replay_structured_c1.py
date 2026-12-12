"""Exercise solution handoff and behavior repair on the frozen Flask C1 case."""

import argparse
import json
import os
from pathlib import Path
import time

import metered_c2 as meter
import offline_c2_wire as wire
import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from replay_c2_discovery import turn_trace
from replay_c2_solution import source
from replay_completion_gate import ANCHOR, CHECK, CHECK_CODE, CORRECT, FAILURE, PARTIAL, edit
from replay_pair_readiness import LIMITS, TARGET, frozen_case
from replay_stage_c import reply_for_sse

SYNTAX = "python-syntax"
STEP = "constructor"
REQUIREMENT = "Reject an empty Blueprint name and preserve a valid name."


class ContextRejectionArm(phase.Arm):
    rejection_attempts = ()

    def exchange(self, packet):
        reply = super().exchange(packet)
        if len(self.receipts) not in self.rejection_attempts:
            return reply
        # Keep the synthetic usage receipt and inject the typed provider error at the bridge.
        assert reply["usage"] and not reply["error"]
        return {"error": {"kind": "context_limit", "usage": reply["usage"],
                          "message": "Offline injected provider context limit."},
                "cache_usage": reply["cache_usage"]}


def proposal(arm, task, payload):
    refs = source(arm, [(TARGET, ANCHOR.strip())])
    assert refs[0]["sha256"].encode() in payload
    return {"solution": {
        "problem": {"current": "The constructor accepts an empty name.",
                    "expected": [{"id": "empty-name", "observation": REQUIREMENT}],
                    "constraints": task["constraints"]},
        "evidence": refs,
        "approach": {"flow": "Validate name before the constructor sets its state.",
                     "invariants": ["A valid name is preserved."],
                     "failure_handling": "Return ValueError for an empty name."},
        "steps": [{"id": STEP, "covers": ["empty-name"], "entrypoint": TARGET, "paths": [TARGET],
                   "required_edits": [TARGET], "evidence_ids": [refs[0]["id"]], "criterion_id": SYNTAX,
                   "behavior": REQUIREMENT, "behavior_check": {
                       "kind": "registered", "criterion_id": CHECK,
                       "expected_signal": "The constructor rejects empty input.",
                   }}],
    }}


def run_arm(config, case, driver, output, binding, context_rejections=0):
    rejection_attempts = tuple(range(4, 4 + context_rejections))
    task = dict(case["fixture"]["task"])
    task["acceptance_criteria"] = [*task["acceptance_criteria"], {
        "id": CHECK, "kind": "behavior", "requirement": REQUIREMENT,
        "argv": ["/usr/bin/python3", "-I", "-c", CHECK_CODE],
    }]
    fixture = {
        **case["fixture"], "task": task, "model": binding.model, "profile": "baseline-v4",
        "minimal": False, "steps": LIMITS["steps"], "tools": LIMITS["tools"],
        "seconds": LIMITS["seconds"], "tokens": LIMITS["input"] + LIMITS["output"],
        "output_tokens": LIMITS["output_per_request"],
    }
    if rejection_attempts:
        fixture.update(context_window_tokens=20_000, output_tokens=4_096)
    phase.initialize(output, Path(case["source"]), fixture)
    repo = output / "repo"
    line, = (index for index, text in enumerate((repo / TARGET).read_text().splitlines(), 1)
             if text == ANCHOR.rstrip("\n"))
    replies = []

    def transport(bound, payload, destination, _remaining):
        number = len(replies) + 1
        turn = number - sum(attempt < number for attempt in rejection_attempts)
        request = json.loads(payload)
        wire.inspect_native_history(request, bound)
        if number in rejection_attempts:
            assert FAILURE.encode() in payload
            calls = []
        elif turn == 1:
            calls = [("read_file", {"path": TARGET, "start_line": line - 12, "end_line": line + 12})]
        elif turn == 2:
            calls = [("submit_solution", proposal(arm, task, payload))]
        elif turn == 3:
            assert f"Current step {STEP}".encode() in payload
            calls = [edit(repo, ANCHOR, PARTIAL + ANCHOR)]
        elif turn == 4:
            assert FAILURE.encode() in payload
            assert api.digest((repo / TARGET).read_bytes()).encode() in payload
            assert f"Current step {STEP}".encode() in payload and b"Problem contract:" in payload
            calls = [edit(repo, PARTIAL + ANCHOR, CORRECT + ANCHOR)]
        elif turn == 5:
            calls = []
        else:
            raise ValueError("The structured C1 run used an unexpected request.")
        phase.check_write_scope("C1", calls)
        blocks = [{"type": "tool_use", "name": name, "input": args, "id": f"c1-{number}-{i}"}
                  for i, (name, args) in enumerate(calls)] or [{"type": "text", "text": json.dumps({
                      "outcome": "finish", "message": "The syntax and behavior checks passed.",
                  })}]
        usage = {"input_tokens": len(payload) // 2, "output_tokens": 40}
        data = wire.recorded_reply(bound, blocks, number, usage, meter.thinking_mode(bound) == "enabled")
        replies.append(api.digest(data))
        return reply_for_sse(bound, destination, data)

    gate = meter.Gate(binding, api.D("100"), LIMITS)
    arm = ContextRejectionArm("C1", f"{binding.model}/structured", output, LIMITS, gate,
                              time.monotonic() + LIMITS["seconds"], binding=binding, transport=transport)
    arm.rejection_attempts = rejection_attempts
    report, status = phase.drive(arm, driver, judge.setup_from(config))
    completed = context_rejections < 2
    expected_steps = 5 + context_rejections if completed else 5
    assert status == 0 and arm.stop is None and len(replies) == expected_steps, report
    assert report["outcome"] == ("completed" if completed else "blocked"), report
    assert gate.pending is None and report["known_tokens"] == gate.input + gate.output
    trace = turn_trace(arm.events)
    assert [(turn, result["status"], intent["call"]["solution_step"]["step_id"], intent.get("replay"))
            for turn, intent, result in trace if intent["call"]["tool"] == "plan_change"] == [(2, "ok", STEP, None)]
    checks = [(turn, intent["call"]["criterion_id"], result["verification_evidence"]["exit_code"],
               result["verification_evidence"]["after"]["fingerprint"])
              for turn, intent, result in trace if intent["call"]["tool"] == "verify"]
    expected_checks = [(3, SYNTAX, 0), (3, CHECK, 1)]
    if completed:
        repair = 4 + context_rejections
        expected_checks.extend([(repair, SYNTAX, 0), (repair, CHECK, 0)])
        red, _, green, _ = [snapshot for _, _, _, snapshot in checks]
        assert red != green
    assert [(turn, name, code) for turn, name, code, _ in checks] == expected_checks, checks
    assert all(first[3] == second[3] for first, second in zip(checks[::2], checks[1::2], strict=True))
    assert checks[-1][3] == report["workspace_snapshot"]["fingerprint"]
    assert phase.event_metrics(arm.events)["writes"] == (2 if completed else 1)
    pressure = None
    if rejection_attempts:
        attempts = [event for event in arm.events if event["kind"] == "model_started"]
        rejected, retry = attempts[3:5]
        assert retry["input_bytes"] < rejected["input_bytes"]
        assert retry["token_reservation"]["input"]["tokens"] < rejected["token_reservation"]["input"]["tokens"]
        errors = [event["error"]["kind"] for event in arm.events if event.get("error")]
        assert errors == ["context_limit"] * context_rejections
        pressure = {"rejected_input_bytes": rejected["input_bytes"], "retry_input_bytes": retry["input_bytes"],
                    "rejected_estimated_tokens": rejected["token_reservation"]["input"]["tokens"],
                    "retry_estimated_tokens": retry["token_reservation"]["input"]["tokens"],
                    "provider_rejections": len(errors)}

    patch = output / "candidate.patch"
    patch.write_bytes(judge.capture_patch(repo, "C1"))
    return {"model": binding.model, "outcome": report["outcome"], "requests": len(replies), "checks": checks,
            "solution_handoff_round": 2, "patch_sha256": api.digest(patch.read_bytes()), "context_retry": pressure}, patch


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "driver", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--context-rejections", type=int, choices=(0, 1, 2), default=0)
    args = parser.parse_args()
    config, case = frozen_case(args.freeze)
    driver, out = args.driver.resolve(strict=True), args.output.resolve()
    if out.parent != judge.setup_from(config)["private_root"].resolve():
        parser.error("Use a new directory under the frozen private root.")
    os.umask(0o077)
    out.mkdir(mode=0o700)
    rows, grades = [], {}
    for binding in api.BINDINGS:
        row, patch = run_arm(config, case, driver, out / binding.model, binding, args.context_rejections)
        digest = row["patch_sha256"]
        if digest not in grades:
            grades[digest] = judge.grade("C1", config, out / f"grade-{len(grades) + 1}", patch.read_bytes())
        score = grades[digest]
        expected_pass = args.context_rejections < 2
        assert score["passed"] == expected_pass and score["outcome"] == "official_swebench", score
        assert (score["fail_to_pass_success"], score["pass_to_pass_success"]) == (int(expected_pass), 59), score
        rows.append(dict(row, independent=score))
    api.save_json(out / "summary.json", {
        "freeze_sha256": api.digest(args.freeze.read_bytes()), "driver_sha256": api.digest(driver.read_bytes()),
        "remote_requests": 0, "runs": rows,
    })


if __name__ == "__main__":
    main()
