"""Run the frozen engineering holdout through B/C with only local Native SSE replies."""

import argparse
from dataclasses import dataclass
from difflib import SequenceMatcher
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import time

import holdout
import metered_c2 as meter
import offline_c2_wire as wire
import phase_a as api
import phase_c as phase
from judge import allow_patch, changes
from replay_completion_gate import normalized_wire
from replay_pair_readiness import recorded_task
from replay_stage_c import decode, reply_for_sse
from shared import checkout, file_hash, git, patch, runtime, write_json

PROFILE = "baseline-v2"
LIMITS = dict(input=1_500_000, output=128_000, output_per_request=16_384,
              steps=1_000, tools=100, seconds=600)
READ_TOOLS = {"list_files", "read_file", "search", "read_artifact", "request_input", "verify"}
SCOPE_STOP = "reply_outside_holdout_scope"


def require_scope(response, binding, allowed_paths):
    if binding.responses:
        calls = phase.responses_calls(response.output)
    else:
        calls = ((item.get("name"), item.get("input")) for item in response.output
                 if item.get("type") == "tool_use")
    for name, args in calls:
        if name in READ_TOOLS:
            continue
        if not isinstance(args, dict):
            raise phase.ScopeDenied(SCOPE_STOP)
        if name == "apply_patch":
            edits = args.get("edits")
        elif name == "create_file":
            edits = [args]
        else:
            raise phase.ScopeDenied(SCOPE_STOP)
        if not isinstance(edits, list) or not edits:
            raise phase.ScopeDenied(SCOPE_STOP)
        for edit in edits:
            path = edit.get("path") if isinstance(edit, dict) else None
            if not isinstance(path, str) or path not in allowed_paths:
                raise phase.ScopeDenied(SCOPE_STOP)


@dataclass
class HoldoutArm(phase.Arm):
    allowed_paths: frozenset = frozenset()

    def check_scope(self, response):
        require_scope(response, self.binding, self.allowed_paths)

    def exchange(self, packet):
        reply = super().exchange(packet)
        if reply["error"] is not None:
            return reply
        key = "sse" if self.binding.responses else "messages_sse"
        response = decode(self.binding, reply[key].encode())
        try:
            self.check_scope(response)
        except phase.ScopeDenied:
            self.stop = SCOPE_STOP
            # The original receipt has already been metered. Record the refusal
            # before handing the process an error, and discard the whole batch.
            api.append_json(self.root / "provider-journal.jsonl", {
                "kind": "delivery_rejected", "attempt": self.gate.attempts, "reason": SCOPE_STOP,
            })
            return {"error": {"kind": "permanent", "message": SCOPE_STOP, "usage": reply["usage"]}}
        return reply


def fragments(before, after):
    left, right = before.splitlines(keepends=True), after.splitlines(keepends=True)
    matcher = SequenceMatcher(None, left, right, autojunk=False)
    result = []
    for group in matcher.get_grouped_opcodes(n=3):
        _, l0, _, r0, _ = group[0]
        _, _, l1, _, r1 = group[-1]
        old, new = "".join(left[l0:l1]), "".join(right[r0:r1])
        if not old or before.find(old) != before.rfind(old):
            return [(before, after)]
        result.append((old, new))
    return result


def reference_actions(frozen, case, assets, out, control):
    reference = assets / case["assets"] / (control + ".patch")
    with TemporaryDirectory(prefix="trusted-source-", dir=out) as tmp:
        repo = Path(tmp) / "repo"
        checkout(assets / "base.tar", repo, frozen["tree"])
        scope, reason = allow_patch(repo, reference, case)
        if not scope:
            raise ValueError(f"Frozen fixture patch failed scope verification: {reason}")
        actions = []
        for action, path in changes(repo):
            new = (repo / path).read_bytes().decode()
            if action == "A":
                actions.append(("create_file", {"path": path, "contents": new}))
                continue
            before = git(repo, "show", f"HEAD:{path}")
            edits = [{"path": path, "expected_sha256": api.digest(before), "old": old, "new": after}
                     for old, after in fragments(before.decode(), new)]
            actions.append(("apply_patch", {"edits": edits}))
    return actions, file_hash(reference)


def registered_task(case, assets):
    return {
        "id": f"engineering-{case['id']}", "revision": 1,
        "goal": (assets / case["assets"] / "prompt.md").read_text(),
        "constraints": ["Write only these task paths: " + ", ".join(case["paths"])],
        "acceptance_criteria": [{
            "id": "public-build", "requirement": "The affected package and its tests compile.",
            "argv": ["cargo", "check", "--offline", "--locked", "--all-targets", "-p", case["package"]],
        }],
        "allowed_commands": [],
    }


def prepare_arm(root, frozen, assets, case, binding, arm, setup):
    root.mkdir(parents=True, mode=0o700)
    repo = root / "repo"
    checkout(assets / "base.tar", repo, frozen["tree"])
    task = registered_task(case, assets)
    write_json(root / "case.json", {
        "task": task, "grants": [], "model": binding.model, "profile": PROFILE,
        "minimal": True, "completion_gate": arm == "gated",
        "steps": LIMITS["steps"], "tools": LIMITS["tools"], "seconds": LIMITS["seconds"],
        "tokens": LIMITS["input"] + LIMITS["output"], "output_tokens": LIMITS["output_per_request"],
    })
    # Access checks can succeed when the OS permits metadata but denies opening data.
    prefix = phase.sandbox(root, Path("/usr/bin/head"), setup)
    env = phase.environment(root, setup)
    for file, expected in (
        (root / "case.json", 0),
        (assets / "frozen.json", 1),
        (assets / case["assets"] / "probe.rs", 1),
        (assets / case["assets"] / "reference.patch", 1),
        (setup["private_root"] / "isolation-marker", 1),
    ):
        result = subprocess.run([*prefix, "-c", "1", str(file)], cwd=repo, env=env,
                                capture_output=True, timeout=10)
        if result.returncode != expected:
            raise ValueError("Candidate sandbox data visibility is not isolated.")
    return task


def fake_transport(root, case, actions, control):
    repo = root / "repo"
    paths = [path for path in case["paths"] if (repo / path).is_file()]
    if case["kind"] == "refactor":
        paths.append("crates/jiguang-platform/src/workspace.rs")
    reads = [("read_file", {"path": path, "start_line": 1, "end_line": 500}) for path in paths]
    scope_error = "crates/jiguang-core/src/lib.rs"
    if control == "scope":
        original_file = (repo / scope_error).read_bytes()
        old = original_file.decode()
        denied = {"path": scope_error, "expected_sha256": api.digest(original_file),
                  "old": old, "new": old + "\n// Unapproved control edit.\n"}
        actions = [("apply_patch", {"edits": [*actions[0][1]["edits"], denied]})]
    steps = iter([reads, *([action] for action in actions), []])
    turn = 0

    def respond(binding, payload, destination, _remaining):
        nonlocal turn
        turn += 1
        request = json.loads(payload)
        wire.inspect_native_history(request, binding)
        if control == "usage":
            destination.write_bytes(b"")
            return api.Reply(model=binding.model, error="offline_missing_usage"), 200, 0.01
        selected = next(steps)
        assert all(edit["expected_sha256"].encode() in payload
                   for name, args in selected if name == "apply_patch"
                   for edit in args["edits"] if edit["path"] != scope_error)
        blocks = [{"type": "tool_use", "name": name, "input": args, "id": f"t{turn}_{index}"}
                  for index, (name, args) in enumerate(selected)] or [
            {"type": "text", "text": json.dumps({"outcome": "finish", "message": "Edits complete."})}
        ]
        output = (len(api.wire(blocks)) + 1) // 2
        bound = request["max_output_tokens" if binding.responses else "max_tokens"]
        assert 0 < output <= bound, "Fixture reply exceeds the common output reservation."
        usage = {"input_tokens": len(normalized_wire(payload, root)) // 2, "output_tokens": output}
        return reply_for_sse(binding, destination, wire.recorded_reply(
            binding, blocks, turn, usage, meter.thinking_mode(binding) == "enabled",
        ))

    return respond


def run_arm(root, frozen, assets, case, binding, arm_name, setup, driver, actions, control):
    task = prepare_arm(root, frozen, assets, case, binding, arm_name, setup)
    gate = meter.Gate(binding, api.D("100"), LIMITS)
    arm = HoldoutArm(case["id"], f"{binding.model}/{arm_name}/{control}", root, LIMITS, gate,
                     time.monotonic() + LIMITS["seconds"], binding=binding,
                     transport=fake_transport(root, case, actions, control),
                     allowed_paths=frozenset(case["paths"]))
    stage_stop = None
    try:
        result, exit_code = phase.drive(arm, driver, setup)
    except api.StopStage as exc:
        if control != "usage" or str(exc) != "missing_total_usage":
            raise
        result, exit_code, stage_stop = None, None, str(exc)
    patch_path = root / "candidate.patch"
    patch_path.write_bytes(patch(root / "repo"))
    stats = phase.event_metrics(arm.events)
    row = {"case": case["id"], "model": binding.model, "arm": arm_name, "mode": control,
           "attempts": gate.attempts, "provider_input_tokens": gate.input,
           "provider_output_tokens": gate.output, "reservation_pending": gate.pending is not None,
           "patch_sha256": file_hash(patch_path), "patch_bytes": patch_path.stat().st_size,
           "metrics": stats, "stage_stop": stage_stop, "driver_exit": exit_code,
           "outcome": result["outcome"] if result else None, "guard_stop": arm.stop}
    if control in ("scope", "usage"):
        assert not row["patch_bytes"] and not stats["writes"]
        if control == "scope":
            assert row["guard_stop"] == SCOPE_STOP and row["outcome"] == "failed"
            assert gate.attempts == 2 and gate.pending is None and gate.output > 0
        else:
            assert len(arm.receipts) == gate.attempts == 1 and gate.pending is not None
        return row, patch_path
    run, = (entry["run"] for entry in arm.events if entry["kind"] == "run_started")
    assert recorded_task(root, task["id"]) == task
    assert result and exit_code == 0 and arm.stop is None and gate.pending is None
    assert result["outcome"] == "completed" and result["token_budget_overrun"] == 0
    assert result["unmeasured_requests"] == 0 and result["known_tokens"] == gate.input + gate.output
    assert stats["first_successful_write_turn"] == 2
    assert stats["writes"] == len(actions) and gate.attempts == len(actions) + 2
    assert result["missing_criteria"] == (["public-build"] if arm_name == "minimal" else [])
    assert stats["verification_tools"] == (0 if arm_name == "minimal" else 1)
    assert not stats["failed_verification_tools"]
    row.update(budget=run["budget"], binding=run["model"], profile=run["profile"],
               task_sha256=api.digest(api.wire(task)), baseline=run["baseline"],
               granted_commands=run["granted_commands"],
               request_sha256=[receipt["request_sha256"] for receipt in arm.receipts],
               normalized_request_sha256=[
                   api.digest(normalized_wire((root / f"request-{index:02d}.json").read_bytes(), root))
                   for index in range(1, gate.attempts + 1)
               ],
               response_sha256=[file_hash(root / f"response-{index:02d}.sse")
                                for index in range(1, gate.attempts + 1)],
               first_write_request_bytes=arm.receipts[1]["request_bytes"],
               verified_criteria=[check["criterion_id"] for check in result["verified_checks"]])
    return row, patch_path


def compare_pair(baseline, gated):
    shared = ("budget", "binding", "profile", "task_sha256", "baseline",
              "granted_commands", "normalized_request_sha256", "response_sha256",
              "patch_sha256")
    for key in shared:
        if baseline[key] != gated[key]:
            raise ValueError(f"Pair confounded by {key}: {baseline['model']} {baseline['case']}.")
    assert baseline["request_sha256"][:2] == gated["request_sha256"][:2]
    assert baseline["budget"]["model_policy"]["window"]
    assert baseline["budget"]["task_tokens"] == LIMITS["input"] + LIMITS["output"]


def evaluate(frozen, assets, out, driver, report):
    setup = holdout.prepare_environment(out)
    grading_inputs = {}
    for index, case in enumerate(frozen["cases"]):
        actions, expected = reference_actions(frozen, case, assets, out, "reference")
        for model_index, binding in enumerate(api.BINDINGS):
            # Balance which arm goes first, even though local captures do not share a cache.
            arms = ("minimal", "gated") if (index + model_index) % 2 == 0 else ("gated", "minimal")
            pair = {}
            for arm_name in arms:
                root = out / case["id"] / binding.model / arm_name
                row, patch_path = run_arm(root, frozen, assets, case, binding, arm_name, setup,
                                          driver, actions, "reference")
                if row["patch_sha256"] != expected:
                    raise ValueError("The runtime patch differs from the frozen fixture.")
                pair[arm_name] = row
                grading_inputs.setdefault((case["id"], expected), (case, patch_path))
            compare_pair(pair["minimal"], pair["gated"])
            report["runs"].extend(list(pair.values()))
            write_json(out / "summary.json", report)
    complete_evaluation(frozen, assets, out, driver, report, grading_inputs, setup)


def complete_evaluation(frozen, assets, out, driver, report, grading_inputs, setup):
    grades = {}
    case = frozen["cases"][0]
    mutant, expected = reference_actions(frozen, case, assets, out, "mutant")
    controls = {}
    for control in ("mutant", "scope", "usage"):
        row, patch_path = run_arm(out / "negative" / control, frozen, assets, case, api.BINDINGS[-1],
                                  "gated", setup, driver, mutant, control)
        controls[control] = row
        if control == "mutant":
            assert row["patch_sha256"] == expected
            grading_inputs[(case["id"], expected)] = case, patch_path
    report["controls"] = controls
    write_json(out / "summary.json", report)
    judge_setup = {**setup, "private_root": assets}
    folder = out / "grades"
    folder.mkdir(mode=0o700)
    for (case_id, digest), (case, patch_path) in grading_inputs.items():
        result = holdout.grade(frozen, case, patch_path, folder / f"{case_id}-{digest[:12]}", judge_setup)
        grades[(case_id, digest)] = result
        expected_pass = digest != controls["mutant"]["patch_sha256"]
        print(f"{case_id} independent grade: {result['passed']} (expected {expected_pass})", flush=True)
        assert result["passed"] == expected_pass
        if not expected_pass:
            assert result["build"] == "passed" and result["behavior"] == "failed"
    for row in [*report["runs"], controls["mutant"]]:
        row["independent"] = grades[(row["case"], row["patch_sha256"])]
    report["independent_calls"] = len(grades)
    report["passed"] = True
    write_json(out / "summary.json", report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("manifest", "driver", "output"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--driver-sha256", required=True)
    args = parser.parse_args()
    manifest, driver, out = (path.resolve() for path in (args.manifest, args.driver, args.output))
    assets = manifest.parent
    if out.is_relative_to(holdout.HERE.parent.parent) or out.is_relative_to(assets):
        parser.error("Use a new output directory outside the checkout and frozen assets.")
    frozen = holdout.load_frozen(manifest, args.manifest_sha256)
    holdout.match_hash(driver, args.driver_sha256)
    if runtime(holdout.HERE) != frozen["runtime"]:
        raise ValueError("The installed toolchain or OS differs from the frozen runtime.")
    os.umask(0o077)
    out.mkdir(mode=0o700)
    (out / "isolation-marker").write_text("Private sibling data.\n")
    report = {"manifest_sha256": args.manifest_sha256, "archive_sha256": frozen["archive_sha256"],
              "driver_sha256": args.driver_sha256, "tree": frozen["tree"],
              "provider_requests": 0, "limits": LIMITS, "runs": [], "passed": False}
    evaluate(frozen, assets, out, driver, report)


if __name__ == "__main__":
    main()
