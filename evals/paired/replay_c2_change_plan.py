"""Replay both C2 histories and a focused first change without a model endpoint."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import time

import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from replay_stage_c import recorded_prefix, reply_for_sse, synthetic_sse

EVENT = "crates/jiguang-core/src/event.rs"
MODEL = "crates/jiguang-core/src/model.rs"
PROJECTION = "crates/jiguang-core/src/event/budget_projection.rs"


def tools(turn, *calls):
    return synthetic_sse([
        {"type": "tool_use", "id": f"offline_{turn}_{index}", "name": name, "input": arguments}
        for index, (name, arguments) in enumerate(calls)
    ])


def focused_turns(repo, repair):
    event = (repo / EVENT).read_bytes()
    model = (repo / MODEL).read_bytes()
    yield tools(1, ("read_file", {"path": EVENT, "start_line": 18, "end_line": 108}))
    yield tools(2, ("read_file", {"path": MODEL, "start_line": 150, "end_line": 176}))
    plan = {
        "behavior": "Project the input and output of one measured ModelFinished receipt.",
        "entrypoint": EVENT, "paths": [EVENT, PROJECTION], "criterion_id": "compile",
        "evidence": [
            {"path": EVENT, "sha256": api.digest(event), "symbol": "ModelFinished {"},
            {"path": MODEL, "sha256": api.digest(model), "symbol": "pub struct Usage {"},
        ],
        "gap": None,
    }
    field = "input_tokns" if repair else "input_tokens"
    projection = (
        "use super::Event;\n\n"
        "pub fn measured_usage(event: &Event) -> Option<(u64, u64)> {\n"
        "    match event {\n"
        "        Event::ModelFinished { usage: Some(usage), .. } => {\n"
        f"            Some((usage.{field}, usage.output_tokens))\n"
        "        }\n"
        "        _ => None,\n"
        "    }\n"
        "}\n"
    )
    yield tools(
        3,
        ("plan_change", {"plan": plan}),
        ("apply_patch", {"edits": [{
            "path": EVENT, "expected_sha256": api.digest(event), "old": "mod tool_projection;",
            "new": "pub mod budget_projection;\nmod tool_projection;",
        }]}),
        ("create_file", {"path": PROJECTION, "contents": projection}),
    )
    if repair:
        yield tools(4, ("apply_patch", {"edits": [{
            "path": PROJECTION, "expected_sha256": api.digest(projection.encode()),
            "old": "usage.input_tokns", "new": "usage.input_tokens",
        }]}))
    # The replay only evaluates the first connected change, with the frozen task still open.
    yield tools(5 if repair else 4, ("request_input", {"message": "Offline first-change boundary reached."}))


def terminal_events(events):
    turn = 0
    started = {}
    writes = []
    verification = []
    for event in events:
        if event["kind"] == "model_started":
            turn = event["attempt"]
        elif event["kind"] == "tool_started":
            intent = event["intent"]
            started[intent["execution_id"]] = (turn, intent)
        elif event["kind"] == "tool_finished":
            index, intent = started[event["execution_id"]]
            result = event["result"]
            effect = intent["effect"]
            if isinstance(effect, dict) and result["status"] == "ok":
                writes.extend({"turn": index, "path": change["path"]}
                              for change in effect.get("files", []) if change["before"] != change["after"])
            if intent["call"]["tool"] == "verify":
                proof = result.get("verification_evidence")
                verification.append({"turn": index, "criterion": intent["call"]["criterion_id"],
                                     "status": result["status"], "receipt": proof})
    return writes, verification


def run_arm(args, config, original, profile, historical):
    scope = config["cases"]["C2"]
    limits = phase.CASES["C2"]
    raw = args.raw / "C2" / original["arm"]
    fixture = dict(scope["fixture"], minimal=False, profile=original["arm"],
                   steps=limits["steps"], tools=limits["tools"], seconds=limits["seconds"],
                   tokens=limits["input"] + limits["output"], output_tokens=limits["output_per_request"])
    if fixture != json.loads((raw / "case.json").read_bytes()):
        raise ValueError("The archived task, grants or limits differ from the C2 freeze.")
    fixture["profile"] = profile
    folder = args.output / original["arm"] / ("historical" if historical else "candidate")
    archive = Path(scope["source"])
    phase.initialize(folder, archive, fixture)

    prefix = recorded_prefix(raw, original, original["requests_started"])
    repair = not historical and original["arm"] == "baseline-v1"
    recorded_requests = prefix if historical else focused_turns(folder / "repo", repair)
    pending = iter(recorded_requests)
    origins = []

    def local_transport(binding, request, destination, _remaining):
        data = next(pending)
        if not historical and len(origins) == 3:
            wire = json.loads(request)
            feedback = json.dumps(wire["messages"])
            assert "compile" in feedback
            if repair:
                assert "Registered check feedback" in feedback
                assert "compilation_error" in feedback and "input_tokns" in feedback
        origins.append(api.digest(data))
        return reply_for_sse(binding, destination, data)

    arm = phase.Arm("C2", profile, folder, limits, phase.Gate(limits, {"held_and_spent": api.D(0)}),
                    time.monotonic() + limits["seconds"], local_transport)
    report, exit_code = phase.drive(arm, args.driver, judge.setup_from(config))
    writes, verification = terminal_events(arm.events)
    assert exit_code == 0 and report is not None, (exit_code, arm.stop)
    if historical:
        assert origins == [api.digest(data) for data in prefix]
        assert [write["turn"] for write in writes] == [23], writes
        assert not verification
    else:
        expected_writes = [{"turn": 3, "path": EVENT}, {"turn": 3, "path": PROJECTION}]
        if repair:
            expected_writes.append({"turn": 4, "path": PROJECTION})
        assert len(origins) == (5 if repair else 4) and writes == expected_writes, writes
        assert [check["turn"] for check in verification] == ([3, 4] if repair else [3])
        assert all(check["criterion"] == "compile" for check in verification)
        assert [check["status"] for check in verification] == (["error", "ok"] if repair else ["ok"])
        proof = verification[-1]["receipt"]
        assert proof["exit_code"] == 0 and proof["before"] == proof["after"]
        if repair:
            assert verification[0]["receipt"]["exit_code"] != 0
            assert verification[0]["receipt"]["before"] != proof["before"]
        assert report["outcome"] == "needs_input" and report["missing_criteria"] == ["format"]
    return {
        "archived_profile": original["arm"], "profile": profile,
        "source": "archived_sse" if historical else "scripted_focused_change",
        "archived_prefix_sha256": [api.digest(data) for data in prefix],
        "response_sha256": origins, "writes": writes, "verification": verification,
        "outcome": report["outcome"], "missing_criteria": report["missing_criteria"],
        "driver_stop": arm.stop, "scripted_compile_repair": repair,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("raw", "freeze", "comparison", "driver", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    for name, path in vars(args).items():
        setattr(args, name, path.resolve())
    if args.output.parent != phase.FIXTURES.resolve():
        parser.error("Use a new directory under evals/paired/.private-v1.")
    os.umask(0o077)
    print("Offline replay. Usage and fees printed by the gate are historical or simulated; there is no endpoint transport.", flush=True)
    freeze = args.freeze.read_bytes()
    config = json.loads(freeze)
    prior = json.loads(args.comparison.read_bytes())
    if api.digest(freeze) != prior["freeze_sha256"]:
        parser.error("The manifest must match the historical profile comparison.")
    scope = config["cases"]["C2"]
    if api.digest(Path(scope["source"]).read_bytes()) != scope["source_sha256"]:
        parser.error("The original frozen C2 source changed.")
    originals = next(case["arms"] for case in prior["cases"] if case["case"] == "C2")
    args.output.mkdir(exist_ok=False)
    runs = [(arm, profile, historical) for arm in originals
            for profile, historical in ((arm["arm"], True), ("baseline-v3", False))]
    with ThreadPoolExecutor(max_workers=2) as workers:
        pending = [workers.submit(run_arm, args, config, arm, profile, historical)
                   for arm, profile, historical in runs]
        results = [job.result() for job in pending]
    api.save_json(args.output / "summary.json", {
        "remote_requests": 0, "freeze_sha256": api.digest(freeze),
        "driver_sha256": api.digest(args.driver.read_bytes()), "results": results,
    })
    print("Offline C2 replay: archived first writes at round 23; scripted connected write and compile at round 3, with a compile repair rechecked at round 4.")


if __name__ == "__main__":
    main()
