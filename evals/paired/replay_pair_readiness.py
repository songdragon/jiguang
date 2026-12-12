"""Calibrate both loops on a frozen public task with no external model transport."""

import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import time

import metered_c2 as meter
import offline_c2_wire as wire
import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from phase_c_solution import FROZEN_SHA256
from replay_stage_c import reply_for_sse

CASE = "C1"
PROFILE = "baseline-v2"
LEGACY_INPUT_BYTES = 32_000
TARGET = "src/flask/blueprints.py"
READS = (TARGET, "src/flask/app.py", "tests/test_blueprints.py")
LIMITS = dict(phase.CASES[CASE], steps=1_000)
ARMS = LIMITS.pop("arms")


def frozen_case(path):
    data = path.read_bytes()
    if api.digest(data) != FROZEN_SHA256:
        raise ValueError("The public case requires the pinned original comparison manifest.")
    config = json.loads(data)
    case = config["cases"][CASE]
    if api.digest(Path(case["source"]).read_bytes()) != case["source_sha256"]:
        raise ValueError("The public source archive differs from the frozen source.")
    setup = judge.setup_from(config)
    for path in (setup["official_runner"], setup["official_dataset"], Path(judge.__file__).resolve()):
        if api.digest(path.read_bytes()) != config["files_sha256"].get(str(path)):
            raise ValueError(f"The independent judging input differs from the freeze: {path.name}.")
    if judge.image_digest() != config["c1_image_id"]:
        raise ValueError("The independent grader image differs from the frozen image.")
    return config, case


def actions_for(repo):
    original = (repo / TARGET).read_bytes()
    anchor = '        if "." in name:\n'
    if original.decode().count(anchor) != 1:
        raise ValueError("The single adjudicated edit needs an exact frozen anchor.")
    replacement = """        if not name:
            raise ValueError("'name' may not be empty.")

""" + anchor
    yield [("read_file", {"path": path, "start_line": 1, "end_line": 500}) for path in READS]
    yield [("apply_patch", {"edits": [{
        "path": TARGET, "expected_sha256": api.digest(original), "old": anchor, "new": replacement,
    }]})]
    yield [("verify", {"criterion_id": "python-syntax"})]


def scripted_transport(repo):
    actions = actions_for(repo)
    attempt = 0

    def transport(binding, payload, destination, _remaining):
        nonlocal attempt
        attempt += 1
        selected = next(actions, None)
        if selected is None:
            blocks = [{"type": "text", "text": json.dumps({
                "outcome": "finish", "message": "The empty-name guard is in place and syntax was checked.",
            })}]
        else:
            blocks = [{"type": "tool_use", "name": name, "input": args, "id": f"turn_{attempt}_{index}"}
                      for index, (name, args) in enumerate(selected)]
        request = json.loads(payload)
        wire.inspect_native_history(request, binding)
        output_key = "max_output_tokens" if binding.responses else "max_tokens"
        usage = {"input_tokens": len(payload) // 2, "output_tokens": min(64, request[output_key])}
        return reply_for_sse(binding, destination, wire.recorded_reply(
            binding, blocks, attempt, usage, meter.thinking_mode(binding) == "enabled",
        ))

    return transport


def common_tools(request_path):
    data = json.loads(request_path.read_bytes())
    return {tool["name"]: tool for tool in data["tools"]}


def recorded_task(root, task_id):
    database, = (root/"state").glob("*/tasks.sqlite3")
    # Read only after the candidate shuts down and checkpoints the WAL.
    wal = database.with_name(database.name + "-wal")
    if wal.is_file() and wal.stat().st_size:
        raise ValueError("The arm left uncheckpointed records in its ledger.")
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro&immutable=1", uri=True)) as store:
        event, = store.execute("SELECT envelope FROM events WHERE task_id = ? AND seq = 1", (task_id,))
    record = json.loads(event[0])
    if record["kind"] != "task_created":
        raise ValueError("No initial task registration in the arm ledger.")
    return record["task"]


def run_arm(config, case, driver, out, binding, name, input_bytes=None):
    minimal = name == "minimal"
    fixture = {
        **case["fixture"], "model": binding.model, "profile": PROFILE, "minimal": minimal,
        "steps": LIMITS["steps"], "tools": LIMITS["tools"], "seconds": LIMITS["seconds"],
        "tokens": LIMITS["input"] + LIMITS["output"], "output_tokens": LIMITS["output_per_request"],
        "input_bytes": input_bytes,
    }
    phase.initialize(out, Path(case["source"]), fixture)
    gate = meter.Gate(binding, api.D("100"), LIMITS)
    arm = phase.Arm(
        CASE, f"{binding.model}/{name}", out, LIMITS, gate, time.monotonic() + LIMITS["seconds"],
        transport=scripted_transport(out/"repo"), binding=binding,
    )
    report, status = phase.drive(arm, driver, judge.setup_from(config))
    if report is None or arm.stop or status != 0:
        raise RuntimeError(f"{binding.model}/{name} stopped before reporting: {status}, {arm.stop}")
    run, = (entry["run"] for entry in arm.events if entry["kind"] == "run_started")
    task = recorded_task(out, fixture["task"]["id"])
    starts = [entry for entry in arm.events if entry["kind"] == "model_started"]
    if (len(starts) != len(arm.receipts) or gate.pending is not None
            or report["unmeasured_requests"] or report["token_budget_overrun"]
            or report["known_tokens"] != gate.input + gate.output):
        raise ValueError("The runtime and transport did not settle the same measured usage.")
    review_requests = sum(bool(entry.get("contract_review")) for entry in starts)
    review_expected = not minimal
    if run.get("review_before_completion", False) != review_expected or bool(review_requests) != review_expected:
        raise ValueError("The run did not follow the arm's declared closeout treatment.")
    metrics = phase.event_metrics(arm.events)
    patch = judge.capture_patch(out/"repo", CASE)
    (out/"candidate.patch").write_bytes(patch)
    row = {
        "arm": name, "model": binding.model, "profile": run["profile"], "outcome": report["outcome"],
        "budget": run["budget"], "binding": run["model"], "baseline": run["baseline"],
        "grants": run["granted_commands"], "task_sha256": api.digest(api.wire(task)),
        "attempts": len(starts), "review_requests": review_requests,
        "first_effective_write_turn": metrics["first_successful_write_turn"],
        "patch_sha256": api.digest(patch), "patch_bytes": len(patch),
        "fixture_input_tokens": gate.input, "fixture_output_tokens": gate.output,
        "native_cache_reads": sum(row["cache_read_tokens"] for row in arm.receipts),
    }
    if input_bytes is not None:
        assert run["budget"]["input_bytes"] == input_bytes
        assert report["outcome"] == "budget_exhausted" and len(starts) == 1 and not patch
        assert f"{input_bytes}-byte input cap" in report["message"]
        row["stop_reason"] = report["message"]
    else:
        assert run["budget"]["model_policy"]["window"]
        assert run["budget"]["task_tokens"] == LIMITS["input"] + LIMITS["output"]
        assert run["budget"]["input_bytes"] > LEGACY_INPUT_BYTES
        assert report["outcome"] == "completed" and metrics["writes"] == 1 and patch
        assert metrics["verification_tools"] >= 1 and not report["missing_criteria"]
        index = row["first_effective_write_turn"]
        assert index == 2
        event = starts[index - 1]
        assert event["input_bytes"] > LEGACY_INPUT_BYTES and event["token_reservation"]
        assert all(start.get("cache_prefix") for start in starts)
        row.update(
            first_write_request_bytes=event["input_bytes"],
            first_write_input_reserved=event["token_reservation"]["input"]["tokens"],
            first_write_shared_prefix_blocks=event["cache_prefix"]["shared_blocks"],
            common_tools=common_tools(out/f"request-{index:02d}.json"),
        )
    return row, patch


def compare_pair(first, second):
    if {first["arm"], second["arm"]} != set(ARMS):
        raise ValueError("The comparison requires one result from each loop.")
    shared = ("model", "profile", "budget", "binding", "baseline", "grants", "task_sha256", "common_tools")
    for key in shared:
        if first[key] != second[key]:
            raise ValueError(f"Comparison changed shared setting {key}.")
    if first["profile"] != PROFILE or first["patch_sha256"] != second["patch_sha256"]:
        raise ValueError("The scripted arms did not yield the same configured reference edit.")
    tools = first["common_tools"]
    tool_names = sorted(tools)
    assert {"apply_patch", "read_file", "verify"} <= set(tool_names)
    schema_digest = api.digest(api.wire(tools))
    for row in (first, second):
        del row["common_tools"]
        row.update(tool_names=tool_names, tool_schema_sha256=schema_digest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "driver", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    config, case = frozen_case(args.freeze)
    driver, out = args.driver.resolve(strict=True), args.output.resolve()
    if out.parent != judge.setup_from(config)["private_root"].resolve():
        parser.error("Use a new directory under the frozen private root.")
    os.umask(0o077)
    out.mkdir(mode=0o700)
    results = []
    grades = {}
    for binding in api.BINDINGS:
        arms = [
            run_arm(config, case, driver, out/binding.model/arm, binding, arm)
            for arm in ARMS
        ]
        compare_pair(arms[0][0], arms[1][0])
        for row, patch in arms:
            digest = row["patch_sha256"]
            if digest not in grades:
                root = judge.private_grading_root(config, CASE, "paired-readiness")
                grades[digest] = judge.grade(CASE, config, root, patch)
            row["independent"] = grades[digest]
            results.append(row)

    baseline, _ = run_arm(config, case, driver, out/"legacy-cap-control",
                          api.BINDINGS[-1], "minimal", LEGACY_INPUT_BYTES)
    api.save_json(out/"summary.json", {
        "case": CASE, "freeze_sha256": FROZEN_SHA256, "driver_sha256": api.digest(driver.read_bytes()),
        "remote_requests": 0, "runs": results, "legacy_cap_control": baseline,
    })
    return 0 if all(row["independent"]["passed"] for row in results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
