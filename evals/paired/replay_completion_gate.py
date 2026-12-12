"""Isolate the completion gate on the frozen public C1 task using only native Fake replies."""

import argparse
import json
import os
from pathlib import Path
import re
import time

import metered_c2 as meter
import offline_c2_wire as wire
import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from replay_pair_readiness import CASE, LIMITS, PROFILE, READS, TARGET, frozen_case, recorded_task
from replay_stage_c import reply_for_sse

ANCHOR = '        if "." in name:\n'
CORRECT = "        if not name:\n            raise ValueError(\"'name' may not be empty.\")\n\n"
PARTIAL = CORRECT.replace("not name", "not import_name")
FAILURE = "Blueprint constructor accepted an empty name"
CHECK = "blueprint-empty-name"
RECOVERY_NONCE = re.compile(rb"(?<=jiguang-recovery/\.jiguang-)[0-9a-f-]{36}(?=-[0-9a-f]{16}\.swap)")
# Exercise the real constructor without installing Flask's runtime dependencies here.
# The independent SWE-bench grade exercises the full Flask package on clean checkouts.
CHECK_CODE = r"""
import ast
from pathlib import Path
import textwrap

source = Path('src/flask/blueprints.py').read_text()
blueprint = next(node for node in ast.parse(source).body if isinstance(node, ast.ClassDef) and node.name == 'Blueprint')
init = next(node for node in blueprint.body if isinstance(node, ast.FunctionDef) and node.name == '__init__')

class Base:
    def __init__(self, **kwargs):
        pass

scope = {'Base': Base, '_sentinel': object()}
method = textwrap.dedent(ast.get_source_segment(source, init, padded=True))
exec('from __future__ import annotations\nclass Blueprint(Base):\n' + textwrap.indent(method, '    '), scope)
build = scope['Blueprint']
assert build('demo', 'example').name == 'demo'
try:
    build('', 'example')
except ValueError:
    pass
else:
    raise AssertionError('Blueprint constructor accepted an empty name')
"""


def edit(repo, previous, proposed):
    before = (repo / TARGET).read_bytes()
    if before.decode().count(previous) != 1:
        raise ValueError("The fixture requires one exact frozen source anchor.")
    return ("apply_patch", {"edits": [{
        "path": TARGET, "expected_sha256": api.digest(before), "old": previous, "new": proposed,
    }]})


def normalized_wire(payload, root):
    # WorkspaceTools reports its retained backup in a run-local Git path.
    # The source digest, filename discriminator and every other block remain exact.
    return RECOVERY_NONCE.sub(b"<execution-id>", payload.replace(os.fsencode(root), b"<arm-root>"))


def transport(root, scenario):
    number = 0
    repo = root / "repo"

    def reply(binding, payload, destination, _remaining):
        nonlocal number
        number += 1
        request = json.loads(payload)
        pairs, reasoning = wire.inspect_native_history(request, binding)
        calls = []
        if number == 1:
            calls = [("read_file", {"path": path, "start_line": 1, "end_line": 500}) for path in READS]
        elif number == 2:
            insert = CORRECT if scenario == "green" else PARTIAL
            calls = [edit(repo, ANCHOR, insert + ANCHOR)]
        elif number == 4 and scenario == "repair":
            assert "Completion rejected." in payload.decode() and FAILURE in payload.decode()
            assert pairs >= len(READS) + 1
            assert binding.model == "glm-5.4" or reasoning > 0
            calls = [edit(repo, PARTIAL + ANCHOR, CORRECT + ANCHOR)]
        elif number != 3 and (scenario != "repair" or number != 5):
            raise ValueError("The completion test made an unexpected model request.")
        blocks = [
            {"type": "tool_use", "name": name, "input": args, "id": f"turn_{number}_{index}"}
            for index, (name, args) in enumerate(calls)
        ] or [{"type": "text", "text": json.dumps({
            "outcome": "finish", "message": "The implementation is ready.",
        })}]
        output_key = "max_output_tokens" if binding.responses else "max_tokens"
        usage = {"input_tokens": len(normalized_wire(payload, root)) // 2,
                 "output_tokens": min(64, request[output_key])}
        return reply_for_sse(binding, destination, wire.recorded_reply(
            binding, blocks, number, usage, meter.thinking_mode(binding) == "enabled",
        ))

    return reply


def run_arm(config, case, driver, root, binding, scenario, gated):
    task = dict(case["fixture"]["task"])
    task["acceptance_criteria"] = [*task["acceptance_criteria"], {
        "id": CHECK, "kind": "behavior", "requirement": "Reject an empty blueprint name.",
        "argv": ["/usr/bin/python3", "-I", "-c", CHECK_CODE],
    }]
    fixture = {
        **case["fixture"], "task": task, "model": binding.model, "profile": PROFILE,
        "minimal": True, "completion_gate": gated, "steps": LIMITS["steps"],
        "tools": LIMITS["tools"], "seconds": LIMITS["seconds"],
        "tokens": LIMITS["input"] + LIMITS["output"], "output_tokens": LIMITS["output_per_request"],
    }
    phase.initialize(root, Path(case["source"]), fixture)
    gate = meter.Gate(binding, api.D("100"), LIMITS)
    name = "gated" if gated else "minimal"
    arm = phase.Arm(CASE, f"{binding.model}/{scenario}/{name}", root, LIMITS, gate,
                    time.monotonic() + LIMITS["seconds"], binding=binding,
                    transport=transport(root, scenario))
    report, status = phase.drive(arm, driver, judge.setup_from(config))
    assert report is not None and status == 0 and arm.stop is None, (name, arm.stop, status)
    assert gate.pending is None and report["unmeasured_requests"] == 0
    assert report["known_tokens"] == gate.input + gate.output
    assert report["outcome"] == "completed" and report["token_budget_overrun"] == 0
    assert recorded_task(root, task["id"]) == task
    run, = (entry["run"] for entry in arm.events if entry["kind"] == "run_started")
    starts = [entry for entry in arm.events if entry["kind"] == "model_started"]
    assert all(not entry.get("contract_review") for entry in starts)
    assert not run.get("review_before_completion", False)
    metrics = phase.event_metrics(arm.events)
    assert metrics["first_successful_write_turn"] == 2
    assert starts[1]["input_bytes"] > 32_000
    assert len(arm.receipts) == len(starts)
    issues = [event["missing"] for event in arm.events if event["kind"] == "completion_evaluated"]
    checks = [
        (event["result"]["verification_evidence"]["criterion_id"],
         event["result"]["verification_evidence"]["exit_code"])
        for event in arm.events if event["kind"] == "tool_finished"
        and event["result"].get("verification_evidence")
    ]
    patch = judge.capture_patch(root / "repo", CASE)
    (root / "candidate.patch").write_bytes(patch)
    row = {
        "model": binding.model, "scenario": scenario, "arm": name, "outcome": report["outcome"],
        "requests": len(starts), "request_prefix_sha256": [row["request_sha256"] for row in arm.receipts[:3]],
        "normalized_prefix_sha256": [
            api.digest(normalized_wire((root / f"request-{n:02d}.json").read_bytes(), root))
            for n in range(1, 4)
        ],
        "response_prefix_sha256": [api.digest((root / f"response-{n:02d}.sse").read_bytes())
                                   for n in range(1, 4)],
        "input_tokens": gate.input, "output_tokens": gate.output, "budget": run["budget"],
        "binding": run["model"], "baseline": run["baseline"], "profile": run["profile"],
        "grants": run["granted_commands"], "task_sha256": api.digest(api.wire(task)),
        "checks": checks, "missing": report["missing_criteria"], "gate_decisions": issues,
        "patch_sha256": api.digest(patch), "first_write_request_bytes": starts[1]["input_bytes"],
        "metrics": metrics,
    }
    return row, patch


def compare(minimal, gated, scenario):
    shared = ("model", "budget", "binding", "baseline", "profile", "grants", "task_sha256",
              "normalized_prefix_sha256", "response_prefix_sha256")
    for key in shared:
        assert minimal[key] == gated[key], (scenario, key)
    assert minimal["request_prefix_sha256"][:2] == gated["request_prefix_sha256"][:2]
    assert minimal["requests"] == 3 and not minimal["checks"] and not minimal["gate_decisions"]
    assert set(minimal["missing"]) == {"python-syntax", CHECK} and not gated["missing"]
    assert gated["gate_decisions"][-1] == []
    assert gated["metrics"]["verification_tools"] == len(gated["checks"])
    expected_checks = [("python-syntax", 0), (CHECK, 0)]
    if scenario == "green":
        assert gated["requests"] == 3 and gated["patch_sha256"] == minimal["patch_sha256"]
        assert gated["checks"] == expected_checks
    else:
        assert gated["requests"] == 5 and gated["patch_sha256"] != minimal["patch_sha256"]
        assert gated["checks"] == [("python-syntax", 0), (CHECK, 1), *expected_checks]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "driver", "output"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    args = parser.parse_args()
    config, case = frozen_case(args.freeze)
    driver, out = args.driver.resolve(strict=True), args.output.resolve()
    if out.parent != judge.setup_from(config)["private_root"].resolve():
        parser.error("Use a new directory under the frozen private root.")
    os.umask(0o077)
    out.mkdir(mode=0o700)
    rows, grades = [], {}
    for binding in api.BINDINGS:
        for scenario in ("green", "repair"):
            folder = out / binding.model / scenario
            baseline = run_arm(config, case, driver, folder / "minimal", binding, scenario, False)
            gated = run_arm(config, case, driver, folder / "gated", binding, scenario, True)
            compare(baseline[0], gated[0], scenario)
            for row, patch in (baseline, gated):
                digest = row["patch_sha256"]
                if digest not in grades:
                    root = judge.private_grading_root(config, CASE, "completion-gate")
                    grades[digest] = judge.grade(CASE, config, root, patch)
                row["independent"] = grades[digest]
                expected = scenario == "green" or row["arm"] == "gated"
                assert row["independent"]["passed"] == expected
                assert row["independent"]["outcome"] == "official_swebench"
                rows.append(row)
            api.save_json(out / "summary.json", {
                "case": CASE, "freeze_sha256": api.digest(args.freeze.read_bytes()),
                "driver_sha256": api.digest(driver.read_bytes()), "remote_requests": 0, "runs": rows,
            })


if __name__ == "__main__":
    main()
