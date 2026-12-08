"""Replay recorded GLM failures and scripted continuations with the real tools."""
import argparse
import io
import json
import os
from pathlib import Path
import time

import phase_a as api
import phase_c as phase
import phase_c_judge as judge


def synthetic_sse(blocks, *, binding=phase.BINDING):
    stop = "tool_use" if any(block["type"] == "tool_use" for block in blocks) else "end_turn"
    usage = {"input_tokens": 500, "output_tokens": 1}
    if binding.model == "deepseek-flash":
        usage["cache_read_input_tokens"] = 0
    frames = [{"type": "message_start", "message": {"role": "assistant", "model": binding.model,
               "content": [], "usage": usage}}]
    for index, block in enumerate(blocks):
        frames.extend([{"type": "content_block_start", "index": index, "content_block": block},
                       {"type": "content_block_stop", "index": index}])
    frames.extend([{"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 20}},
                   {"type": "message_stop"}])
    return b"".join(b"data: " + api.wire(frame) + b"\n\n" for frame in frames)


def decode(binding, data):
    decoder = api.Decode(binding)
    api.read_events(io.BytesIO(data), io.BytesIO(), decoder, time.monotonic())
    return decoder.reply


def reply_for_sse(binding, path, data):
    path.write_bytes(data)
    return decode(binding, data), 200, .01


def recorded_prefix(raw, original, count):
    results = []
    for request in original["requests"][:count]:
        path = raw / f"response-{request['attempt']:02d}.sse"
        data = path.read_bytes()
        if api.digest(data) != request["response_sha256"]:
            raise ValueError(f"Recorded response changed: {path.name}")
        results.append(data)
    if len(results) != count:
        raise ValueError("Recorded prefix is shorter than the selected boundary.")
    return results


def tool_args(data, name):
    return next(block["input"] for block in decode(phase.BINDING, data).output
                if block.get("type") == "tool_use" and block.get("name") == name)


def flask_continuation(arm, prefix):
    last = prefix[-1]
    if arm == "jiguang":
        args = tool_args(last, "apply_patch")
        edits = [dict(edit, path="tests/test_blueprints.py") for edit in args["edits"]]
        writes = [("apply_patch", {"edits": edits})]
    else:
        args = tool_args(last, "write_file")
        if args["expected_sha256"] != "null":
            raise ValueError("The recorded creation error changed.")
        writes = [("write_file", dict(args, expected_sha256=None))]
    return [writes, [("verify", {"criterion_id": "python-syntax"})]]


def rust_continuation(repo, reference, profile):
    paths = judge.git(reference, "diff", "--cached", "--name-only", "-z").decode().rstrip("\0").split("\0")
    reads, writes, edits = [], [], []
    for path in paths:
        baseline = repo / path
        contents = (reference / path).read_text()
        sha = None
        if baseline.is_file():
            original = baseline.read_bytes()
            sha = api.digest(original)
            reads.append(("read_file", {"path": path, "start_line": 1, "end_line": 80}))
        if profile == "baseline-v1":
            writes.append(("write_file", {"path": path, "contents": contents, "expected_sha256": sha}))
        elif sha is None:
            writes.append(("create_file", {"path": path, "contents": contents}))
        else:
            edits.append({"path": path, "old": original.decode(), "new": contents, "expected_sha256": sha})
    if edits:
        writes.append(("apply_patch", {"edits": edits}))
    return [[("list_files", {"path": "crates/jiguang-cli/src"})], reads, writes,
            [("verify", {"criterion_id": name}) for name in ("compile", "format")]]


def scripted_responses(groups):
    for index, group in enumerate(groups):
        yield synthetic_sse([{"type": "tool_use", "name": name, "input": args,
                             "id": f"replay_tool_{index}_{position}"}
                             for position, (name, args) in enumerate(group)])
    text = '{"outcome":"finish","message":"Recorded recovery verified on the final workspace."}'
    for _ in range(3):
        yield synthetic_sse([{"type": "text", "text": text}])


def run_arm(args, config, case, original, count, control=None):
    name = original["arm"]
    profile = args.candidate_profile if name == "jiguang" else "baseline-v1"
    root = args.output / case / (control or name)
    raw = args.raw / case / name
    limits = phase.CASES[case]
    source = config["cases"][case]
    prefix = recorded_prefix(raw, original, count)
    fixture = dict(source["fixture"], minimal=name == "minimal", steps=limits["steps"],
                   tools=limits["tools"], seconds=limits["seconds"],
                   tokens=limits["input"] + limits["output"], output_tokens=limits["output_per_request"])
    if not control:
        frozen = json.loads((raw / "case.json").read_bytes())
        if fixture != frozen:
            raise ValueError("The replay must use the frozen task and command grants.")
    fixture["profile"] = profile
    archive = Path(source["source"])
    if api.digest(archive.read_bytes()) != source["source_sha256"]:
        raise ValueError("The base archive changed.")
    phase.initialize(root, archive, fixture)
    ending = (() if control else flask_continuation(name, prefix) if case == "C1"
              else rust_continuation(root / "repo", args.reference_tree, profile))
    continuations = iter(()) if control else scripted_responses(ending)
    origins = []

    def local_transport(binding, request, destination, remaining):
        if len(origins) < len(prefix):
            data = prefix[len(origins)]
            origin = "original_replay"
        else:
            data = next(continuations)
            origin = "scripted_continuation"
        origins.append({"index": len(origins) + 1, "source": origin, "sha256": api.digest(data)})
        return reply_for_sse(binding, destination, data)

    arm = phase.Arm(case, name, root, limits, phase.Gate(limits, {"held_and_spent": api.D(0)}),
                    time.monotonic() + limits["seconds"], local_transport)
    report, code = phase.drive(arm, args.driver, judge.setup_from(config))
    events = arm.events
    errors = [event["error"] for event in events if event["kind"] == "model_finished" and event["error"]]
    command_status = []
    command_ids = {}
    for event in events:
        if event["kind"] == "tool_started" and event["intent"]["call"]["tool"] == "run_command":
            intent = event["intent"]
            command_ids[intent["execution_id"]] = (intent["call"]["argv"][0], intent["effect"])
        if event["kind"] == "tool_finished" and event["execution_id"] in command_ids:
            program, effect = command_ids[event["execution_id"]]
            command_status.append({"program": program, "effect": effect, "status": event["result"]["status"]})
    metrics = phase.event_metrics(events)
    outcome = report["outcome"] if report else None
    record = {"case": case, "arm": name, "profile": profile, "outcome": outcome, "exit": code,
              "metrics": metrics, "origins": origins, "command_status": command_status,
              "model_error_kinds": [error["kind"] for error in errors], "stop": arm.stop}
    patch = judge.capture_patch(root / "repo", case)
    (root / "candidate.patch").write_bytes(patch)
    record["patch_sha256"] = api.digest(patch)
    api.save_json(root / "replay-result.json", record)
    print(case, control or name, outcome, metrics, command_status, flush=True)
    if control:
        assert code == 0 and outcome == "needs_input"
        assert command_status == [{"program": "/usr/bin/python3", "effect": "read_only", "status": "needs_approval"}]
        assert not (root / "repo" / "tests/test_blueprint_empty_name.py").exists()
        return record
    assert code == 0 and outcome == "completed", (root, record, report)
    assert all(command["effect"] == "read_only" and command["status"] == "error" for command in command_status)
    assert metrics["writes"] and metrics["verification_tools"] and not metrics["failed_verification_tools"]
    assert report["missing_criteria"] == [] and report["workspace_snapshot"]
    if case == "C1" and name == "jiguang":
        rejected = [event["tool_rejection"] for event in events if event.get("tool_rejection")]
        assert not errors and any(call["name"] == "apply_patch" for row in rejected for call in row["batch"]["calls"])
        feedback = (root / f"request-{count + 1:02d}.json").read_text()
        assert "tool_result" in feedback and "path" in feedback
    if case == "C2":
        assert len(command_status) == 1 and command_status[0]["program"] == "ls"
        next_request = (root / f"request-{count + 1:02d}.json").read_text()
        assert "Command was rejected before execution" in next_request and "list_files" in next_request
    if profile == "baseline-v2":
        first = json.loads((root / "request-01.json").read_bytes())
        before_edit = json.loads((root / f"request-{metrics['first_successful_write_turn']:02d}.json").read_bytes())
        assert "professional software engineer" in first["system"]
        assert first["system"] == before_edit["system"] and first["tools"] == before_edit["tools"]
        assert {tool["name"] for tool in first["tools"]} >= {"list_files", "apply_patch", "create_file", "verify"}
        assert "First edit focus" in json.dumps(before_edit["messages"])
        record["prompt_and_first_edit_verified"] = True
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("raw", "evidence", "freeze", "driver", "reference-tree", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--candidate-profile", choices=("baseline-v1", "baseline-v2"), default="baseline-v1")
    args = parser.parse_args()
    for name, path in vars(args).items():
        if isinstance(path, Path):
            setattr(args, name, path.resolve())
    if args.output.parent != phase.FIXTURES.resolve():
        parser.error("Use a new ignored directory in evals/paired/.private-v1.")
    os.umask(0o077)
    original = json.loads(args.evidence.read_bytes())
    config = json.loads(args.freeze.read_bytes())
    if api.digest(args.freeze.read_bytes()) != original["freeze_sha256"]:
        parser.error("The hash must match the original Stage C freeze.")
    args.output.mkdir(mode=0o700, exist_ok=False)
    cutoff = {("C1", "jiguang"): 6, ("C1", "minimal"): 8, ("C2", "jiguang"): 1, ("C2", "minimal"): 3}
    controls, results = [], []
    for entry in original["cases"]:
        for arm in entry["arms"]:
            case, name = entry["case"], arm["arm"]
            results.append(run_arm(args, config, case, arm, cutoff[(case, name)]))
            if (case, name) == ("C1", "minimal"):
                controls.append(run_arm(args, config, case, arm, 9, "unauthorized-command"))
    api.save_json(args.output / "summary.json", {
        "offline": True, "remote_requests": 0,
        "original_freeze_sha256": original["freeze_sha256"], "driver_sha256": api.digest(args.driver.read_bytes()),
        "cases": results, "controls": controls,
    })


if __name__ == "__main__":
    main()
