"""Continue recorded C2 openings with Fake, restart at handoff, and grade offline."""

import argparse
import json
import os
from pathlib import Path
import time

import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from metered_c2 import LIMITS, fixture
from phase_c_solution import FROZEN_SHA256, load_freeze
from replay_c2_solution import (
    COMMANDS, EVENT, GOOD, MAIN, MODEL, REVISE, SQLITE, WORKSPACE,
    attest, continuation, finished, inspect_native_history, recorded_reply, tools,
)
from replay_stage_c import decode, reply_for_sse
from shadow_meter import RustRequestMeter
from shared import file_hash, read_json, write_json

OPENING_ROUNDS = 6
DOCUMENTS = [
    {"id": "cli-boundary", "path": "docs/architecture.md", "heading": "1. 运行边界",
     "title": "CLI boundary", "summary": "Project runtime and module boundaries.",
     "required": True, "step": "cli"},
    {"id": "repository-layout", "path": "docs/repository-layout.md", "heading": "依赖方向",
     "title": "Repository layout", "summary": "Optional crate dependency direction."},
]


def opening(archive, evidence, model, task):
    root = archive / model
    original = read_json(root / "case.json")
    if original["task"] != task:
        raise ValueError("Recorded opening uses a different frozen task.")
    row = next(row["after"] for row in evidence["runs"] if row["model"] == model)
    responses = []
    for receipt in row["per_round"][:OPENING_ROUNDS]:
        data = (root / f"response-{receipt['round']:02}.sse").read_bytes()
        if api.digest(data) != receipt["response_sha256"] or not receipt["terminal"]:
            raise ValueError("Archived response digest or terminal status differs.")
        responses.append(data)
    if len(responses) != OPENING_ROUNDS:
        raise ValueError("Missing recorded opening responses.")
    return responses


def memory_views(root, task):
    matches = list((root / "state").glob(f"*/{task}/memory"))
    assert len(matches) == 1, matches
    path, = matches
    view = read_json(path / "index.json")
    assert view["task_id"] == task and (path / "checkpoint.md").is_file()
    return path, view


def native_opening_rows(request, model, repo):
    expected = {EVENT, MAIN if model == "deepseek-flash" else COMMANDS}
    blocks = [block for message in request["messages"] for block in message["content"]]
    reads = {block["id"]: block["input"]["path"] for block in blocks
             if block["type"] == "tool_use" and block["name"] == "read_file"}
    coverage = {}
    for block in blocks:
        path = reads.get(block.get("tool_use_id"))
        if path not in expected or block["type"] != "tool_result" or block.get("is_error"):
            continue
        rows = json.loads(block["content"])["output"].splitlines()
        numbered = [item.split(" | ", 1) for item in rows if " | " in item
                    and item.split(" | ", 1)[0].isdigit()]
        source = (repo / path).read_text().splitlines()
        assert all(source[int(number)-1] == line for number, line in numbered)
        coverage[path] = len(numbered)
    assert coverage.keys() == expected and all(count >= 100 for count in coverage.values()), coverage
    return coverage


def rendered_memory(request):
    sections = [item["text"] for message in request["messages"] for item in message["content"]
                if item.get("type") == "text" and item["text"].startswith('{"task_memory":')]
    assert sections
    return json.loads(sections[-1])["task_memory"]


def milestones(arm):
    rounds = {}
    for event in arm.events:
        if event["kind"] == "model_started":
            rounds["current"] = rounds.get("current", 0) + 1
        elif event["kind"] == "tool_started":
            rounds[event["intent"]["execution_id"]] = rounds.get("current", 0)
    writes = []
    checks = []
    for intent, result in finished(arm):
        round_ = rounds[intent["execution_id"]]
        effect = intent["effect"]
        if result["status"] == "ok" and isinstance(effect, dict) and effect.get("files"):
            writes.extend((round_, edit["path"], edit["after"]) for edit in effect["files"]
                          if edit["before"] != edit["after"])
        proof = result.get("verification_evidence")
        if proof and writes and round_ >= writes[0][0] and result["status"] == "ok":
            checks.append({"round": round_, "criterion": proof["criterion_id"],
                           "snapshot": proof["before"]["fingerprint"]})
    assert writes and checks
    assert len(writes) == len(set((path, sha) for _, path, sha in writes))
    return {"first_write_round": writes[0][0], "first_write_path": writes[0][1],
            "first_passing_post_write_check": checks[0], "effective_file_changes": len(writes)}


def evaluate(args, config, binding, meter, evidence):
    scenario = REVISE if binding.model == "deepseek-flash" else GOOD
    root = args.output / binding.model
    frozen = config["cases"]["C2"]
    case = dict(fixture(config, binding), profile="adaptive", coding_requests=True,
                task_token_limits=phase.directional_token_limits(LIMITS), documents=DOCUMENTS)
    task = case["task"]["id"]
    records = opening(args.archive, evidence, binding.model, case["task"])
    phase.initialize(root, Path(frozen["source"]), case)
    setup = judge.setup_from(config)
    gate = phase.Gate(LIMITS, {"held_and_spent": api.D(0)},
                      currency_cap={"USD": api.D(".80"), "CNY": api.D(12)}[binding.currency],
                      binding=binding, high_reasoning=True, meter=meter)
    wires = {}
    state = {"paused": False, "rebuilt": False}
    turn_ids = iter(range(100, 1000))

    def fake(bound, body, destination, _remaining):
        index = gate.attempts
        request = json.loads(body)
        inspect_native_history(request, bound)
        wires["current"] = body.decode()
        if index <= OPENING_ROUNDS:
            return reply_for_sse(bound, destination, records[index - 1])
        if index == OPENING_ROUNDS + 1:
            state["opening_coverage"] = native_opening_rows(request, bound.model, root / "repo")
            assert not rendered_memory(request)["required_document_sections"]
            staged = tools(next(turn_ids), ("search_memory", {"query": "Repository layout"}))
        elif index == OPENING_ROUNDS + 2:
            assert "document_ref" in wires["current"]
            staged = tools(next(turn_ids), ("read_memory", {"id": "repository-layout"}))
        elif not state["paused"] and "Current step cli" in wires["current"]:
            assert rendered_memory(request)["required_document_sections"]
            assert "Step handoff" in wires["current"] and "source_excerpt" in wires["current"]
            state["paused"] = True
            staged = tools(next(turn_ids), ("request_input", {"message": "Offline restart at the verified step handoff."}))
        else:
            if state["paused"] and not state["rebuilt"]:
                _, view = memory_views(root, task)
                assert view["cursor"] > state["cursor_before_restart"]
                assert view["active_step"] == "cli" and "projection" in view["finished_steps"]
                assert rendered_memory(request)["required_document_sections"][0]["reference"]["document"]["id"] == "cli-boundary"
                state["rebuilt"] = True
            staged = next(script)
        blocks = decode(phase.BINDING, staged).output
        usage = {"input_tokens": min(len(body) // 2, gate.pending[0] * 85 // 100),
                 "output_tokens": 64}
        data = recorded_reply(bound, blocks, index, usage, True)
        # Keep the provider's actual model identity across the synthetic continuation.
        if arm.resolved_model != bound.model:
            data = data.replace(api.wire(bound.model), api.wire(arm.resolved_model))
        return reply_for_sse(bound, destination, data)

    arm = phase.Arm("C2", "memory-" + binding.model, root, LIMITS, gate,
                    time.monotonic() + LIMITS["seconds"], transport=fake, binding=binding)
    actions = {"core": [(EVENT, "pub enum Event"), (MODEL, "pub struct Usage")],
               "initial_cli": [(COMMANDS, "async fn dispatch_with_control"), (MAIN, "Status {")],
               "extra_cli": [(WORKSPACE, "pub fn discover("), (SQLITE, "pub fn open(")],
               "faulty": scenario == REVISE, "adaptive": True}
    script = continuation(arm, wires, lambda: next(turn_ids), actions)
    report, code = phase.drive(arm, args.driver, setup)
    assert code == 0 and report["outcome"] == "needs_input" and state["paused"], (report, arm.stop)
    memory, view = memory_views(root, task)
    assert view["active_step"] == "cli" and "projection" in view["finished_steps"]
    state["cursor_before_restart"] = view["cursor"]
    for name in ("checkpoint.md", "index.json"):
        (memory / name).unlink()
    report, code = phase.drive(arm, args.driver, setup, ("--resume-ledger",))
    assert code == 0 and report["outcome"] == "completed" and state["rebuilt"], (report, arm.stop)
    _, view = memory_views(root, task)
    assert view["outcome"] == "completed" and view["workspace"] == report["workspace_snapshot"]
    trace = attest(arm, scenario)
    assert trace["path_confirmed"] and gate.pending is None
    patch = judge.capture_patch(root / "repo", "C2")
    (root / "candidate.patch").write_bytes(patch)
    grade = judge.grade("C2", config, judge.private_grading_root(config, "C2", root.name + "-memory"), patch)
    result = {
        "model": binding.model, "scenario": scenario, "remote_requests": 0,
        "recorded_rounds": OPENING_ROUNDS, "total_requests": len(arm.receipts),
        "outcome": report["outcome"], "state": state,
        "patch_sha256": api.digest(patch), "independent": grade,
        "checkpoints": [event["checkpoint"] for event in arm.events if event["kind"] == "context_checkpointed"],
        "milestones": milestones(arm), **trace,
    }
    write_json(root / "result.json", result)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for path in ("driver", "meter", "freeze", "archive", "evidence", "output"):
        parser.add_argument(f"--{path}", type=Path, required=True)
    parser.add_argument("--model", choices=("deepseek-flash", "glm-5.4"))
    args = parser.parse_args()
    os.umask(0o077)
    config = load_freeze(args.freeze)
    if args.output.resolve().parent != judge.setup_from(config)["private_root"].resolve():
        parser.error("Use the frozen private directory outside the workspace.")
    args.output.mkdir(mode=0o700)
    evidence = read_json(args.evidence)
    if evidence["freeze_sha256"] != FROZEN_SHA256:
        parser.error("Archive evidence must match the frozen C2 digest.")
    meter = RustRequestMeter(args.meter, file_hash(args.meter))
    selected = [binding for binding in api.BINDINGS[1:] if args.model in (None, binding.model)]
    rows = [evaluate(args, config, binding, meter, evidence) for binding in selected]
    write_json(args.output / "summary.json", {"driver_sha256": file_hash(args.driver),
               "meter_sha256": meter.sha256, "freeze_sha256": FROZEN_SHA256,
               "remote_requests": 0, "runs": rows})
    return int(not all(row["independent"]["passed"] for row in rows))


if __name__ == "__main__":
    raise SystemExit(main())
