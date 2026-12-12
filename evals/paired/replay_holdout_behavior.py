"""Replay protected public behavior checks on the frozen private holdout."""

import argparse
import json
import os
from pathlib import Path
import selectors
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
from replay_holdout_pair import (
    LIMITS, HoldoutArm, fragments, prepare_arm, reference_actions,
)
from replay_pair_readiness import recorded_task
from replay_stage_c import reply_for_sse
from shared import checkout, file_hash, git, patch, read_json, runtime, write_json

TARGET = "jg_public_behavior"
TEST = "public_behavior"
CHECK = "public-behavior"
MARKER = b"public-behavior: "
REQUIREMENTS = {
    "H1": "A source read whose explicit start is beyond EOF fails without source evidence.",
    "H2": "The next page includes the adjacent task when the two timestamps are equal.",
    "H3": "A workspace with a commit includes the untracked file's content in the report.",
}


def public_inputs(case, public, root):
    repo = root / "repo"
    relative = f"crates/{case['package']}/tests/{TARGET}.rs"
    test = repo / relative
    test.parent.mkdir(exist_ok=True)
    with test.open("xb") as file:
        file.write((public.parent / f"{case['id']}.rs").read_bytes())
    exclude = repo / ".git" / "info" / "exclude"
    with exclude.open("a") as file:
        file.write(f"\n/{relative}\n")
    assert git(repo, "check-ignore", "--", relative).decode().strip() == relative
    deny_files = " ".join(f"(literal {json.dumps(str(path))})" for path in (test, exclude))
    # Keep writable sibling source paths. Deny removing the ancestor directories
    # or replacing the protected test and exclusion entries in this process tree.
    parents = sorted({path for leaf in (test, exclude) for path in leaf.parents if path.is_relative_to(repo)})
    deny_dirs = " ".join(f"(literal {json.dumps(str(path))})" for path in parents)
    rules = f" (deny file-write* {deny_files}) (deny file-write-unlink {deny_dirs})"
    return test, exclude, rules


def protected_launch(root, executable, setup, rules):
    sandbox, option, profile, program = phase.sandbox(root, executable, setup)
    return sandbox, option, profile + rules, program


def confirm_protection(root, setup, test, exclude, rules):
    env = phase.environment(root, setup)
    for file in (test, exclude):
        before = file_hash(file)
        for program, args in (
            ("/bin/sh", ["-c", 'printf blocked >> "$1"', "check", str(file)]),
            ("/bin/mv", [str(file), str(root / "protected-file-moved")]),
        ):
            prefix = protected_launch(root, Path(program), setup, rules)
            result = subprocess.run(
                [*prefix, *args], cwd=root / "repo", env=env, capture_output=True, timeout=10,
            )
            assert result.returncode != 0 and b"Operation not permitted" in result.stderr
            assert file_hash(file) == before
    # Distinguish an enforced rule from a launcher that cannot start anything.
    prefix = protected_launch(root, Path("/usr/bin/head"), setup, rules)
    result = subprocess.run([*prefix, "-c", "1", str(test)], cwd=root / "repo",
                            env=env, capture_output=True, timeout=10)
    assert result.returncode == 0 and result.stdout


def receive_packet(arm, child, packet):
    if "event" in packet:
        event = packet["event"]
        arm.events.append(event)
        api.append_json(arm.root / "events.jsonl", event)
    elif "report" in packet:
        return packet["report"]
    else:
        reply = arm.exchange(packet)
        child.stdin.write(api.wire(reply) + b"\n")
        child.stdin.flush()
    return None


def drive_protected(arm, driver, setup, rules):
    root = arm.root
    argv = [*protected_launch(root, driver, setup, rules), str(root)]
    env = phase.environment(root, setup)
    report = None
    with (root / "driver.stderr").open("wb") as error, subprocess.Popen(
        argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=error, env=env,
    ) as child:
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(child.stdout, selectors.EVENT_READ)
                pending = bytearray()
                while selector.select(max(0, arm.deadline + 4 - time.monotonic())):
                    data = os.read(child.stdout.fileno(), 65_536)
                    if not data:
                        break
                    pending.extend(data)
                    while (newline := pending.find(b"\n")) >= 0:
                        packet = json.loads(pending[:newline])
                        del pending[:newline + 1]
                        report = receive_packet(arm, child, packet) or report
            child.wait(timeout=4)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
    return report, child.returncode


def store_public_criterion(root, task, package, case_id):
    task["acceptance_criteria"].append({
        "id": CHECK, "kind": {"cargo_test": {"name": TEST}}, "requirement": REQUIREMENTS[case_id],
        "argv": ["cargo", "test", "--offline", "--locked", "-p", package,
                 "--test", TARGET, "--", TEST, "--exact", "--test-threads=1"],
    })
    fixture = read_json(root / "case.json")
    fixture["task"] = task
    write_json(root / "case.json", fixture)


def reference_files(frozen, assets, case, out):
    with TemporaryDirectory(prefix="trusted-expected-", dir=out) as directory:
        repo = Path(directory) / "repo"
        checkout(assets / "base.tar", repo, frozen["tree"])
        reference = assets / case["assets"] / "reference.patch"
        ok, reason = allow_patch(repo, reference, case)
        if not ok:
            raise ValueError(reason)
        return {name: (repo / name).read_bytes() for _, name in changes(repo)}


def repair_calls(repo, expected, payload):
    edits = []
    for name, reference in expected.items():
        current = (repo / name).read_bytes()
        if current != reference:
            digest = api.digest(current)
            assert digest.encode() in payload, "Repair did not receive the current source version."
            edits.extend({"path": name, "expected_sha256": digest, "old": old, "new": new}
                         for old, new in fragments(current.decode(), reference.decode()))
    assert edits
    return [("apply_patch", {"edits": edits})]


def verification_receipts(events):
    return [
        {"criterion": evidence["criterion_id"], "status": row["result"]["status"],
         "named": evidence.get("cargo_test"), "exit_code": evidence["exit_code"]}
        for row in events if row["kind"] == "tool_finished"
        if (evidence := row["result"].get("verification_evidence"))
    ]


def scripted_replies(root, actions, expected, events):
    repo = root / "repo"
    paths = dict.fromkeys(item["path"] for kind, args in actions if kind == "apply_patch"
                          for item in args["edits"])
    reads = [("read_file", {"path": path, "start_line": 1, "end_line": 500}) for path in paths]
    initial = iter([reads, *([action] for action in actions), []])
    attempt = 0
    repair_sent = False

    def respond(binding, payload, destination, _remaining):
        nonlocal attempt, repair_sent
        attempt += 1
        request = json.loads(payload)
        wire.inspect_native_history(request, binding)
        selected = next(initial, None)
        if selected is None:
            actual = verification_receipts(events)
            if not repair_sent:
                named = actual[-1]
                assert named["criterion"] == CHECK and named["status"] == "error"
                assert named["named"] == {"name": TEST, "status": "not_passed"}
                assert MARKER in payload and b"Completion rejected." in payload
                selected = repair_calls(repo, expected, payload)
                repair_sent = True
            else:
                assert attempt == len(actions) + 4
                selected = []
        blocks = [{"type": "tool_use", "name": name, "input": args, "id": f"turn_{attempt}_{index}"}
                  for index, (name, args) in enumerate(selected)] or [
            {"type": "text", "text": json.dumps({"outcome": "finish", "message": "Implementation complete."})}
        ]
        output = (len(api.wire(blocks)) + 1) // 2
        bound = request["max_output_tokens" if binding.responses else "max_tokens"]
        assert 0 < output <= bound
        usage = {"input_tokens": len(normalized_wire(payload, root)) // 2, "output_tokens": output}
        return reply_for_sse(binding, destination, wire.recorded_reply(
            binding, blocks, attempt, usage, meter.thinking_mode(binding) == "enabled",
        ))

    return respond


def run_arm(root, frozen, assets, case, binding, name, setup, driver, public, actions, expected):
    task = prepare_arm(root, frozen, assets, case, binding, name, setup)
    test, exclude, rules = public_inputs(case, public, root)
    before = [file_hash(path) for path in (test, exclude)]
    confirm_protection(root, setup, test, exclude, rules)
    store_public_criterion(root, task, case["package"], case["id"])
    events = []
    gate = meter.Gate(binding, api.D("100"), LIMITS)
    arm = HoldoutArm(case["id"], f"{binding.model}/{name}", root, LIMITS, gate,
                     time.monotonic() + LIMITS["seconds"], binding=binding, events=events,
                     transport=scripted_replies(root, actions, expected, events),
                     allowed_paths=frozenset(case["paths"]))
    result, status = drive_protected(arm, driver, setup, rules)
    assert result and status == 0 and arm.stop is None and gate.pending is None
    assert result["outcome"] == "completed"
    assert not result["token_budget_overrun"] and result["unmeasured_requests"] == 0
    assert result["known_tokens"] == gate.input + gate.output
    assert recorded_task(root, task["id"]) == task
    assert [file_hash(path) for path in (test, exclude)] == before
    counts = phase.event_metrics(events)
    assert counts["first_successful_write_turn"] == 2
    common = len(actions) + 2
    assert gate.attempts == common + (2 if name == "gated" else 0)
    checks = verification_receipts(events)
    if name == "gated":
        assert not result["missing_criteria"]
        assert [check["status"] for check in checks] == ["ok", "error", "ok", "ok"]
        assert checks[-1]["named"] == {"name": TEST, "status": "passed"}
    else:
        assert not checks and set(result["missing_criteria"]) == {"public-build", CHECK}
    candidate = root / "candidate.patch"
    candidate.write_bytes(patch(root / "repo"))
    assert TARGET.encode() not in candidate.read_bytes()
    run, = (row["run"] for row in events if row["kind"] == "run_started")
    return {
        "case": case["id"], "model": binding.model, "arm": name, "outcome": result["outcome"],
        "setup": {field: run[field] for field in ("budget", "profile", "baseline", "granted_commands")},
        "model_binding": run["model"], "task_sha256": api.digest(api.wire(task)),
        "attempts": gate.attempts, "fixture_input_tokens": gate.input, "fixture_output_tokens": gate.output,
        "fixture_probe_sha256": before[0], "patch_sha256": file_hash(candidate), "checks": checks,
        "before_finish_requests_sha256": [
            api.digest(normalized_wire((root / f"request-{n:02d}.json").read_bytes(), root))
            for n in range(1, common + 1)
        ],
        "raw_request_sha256": [record["request_sha256"] for record in arm.receipts],
        "before_finish_responses_sha256": [
            file_hash(root / f"response-{n:02d}.sse") for n in range(1, common + 1)
        ],
    }, candidate


def evaluate(frozen, assets, public, out, driver, report):
    setup = holdout.prepare_environment(out)
    grades = {}
    for case in frozen["cases"]:
        expected = reference_files(frozen, assets, case, out)
        actions, bad = reference_actions(frozen, case, assets, out, "mutant")
        good = case["sha256"]["reference.patch"]
        for binding in api.BINDINGS:
            pair = [
                run_arm(out / case["id"] / binding.model / name, frozen, assets, case,
                        binding, name, setup, driver, public, actions, expected)
                for name in ("minimal", "gated")
            ]
            minimal, gated = (item[0] for item in pair)
            for field in ("setup", "task_sha256", "model_binding", "fixture_probe_sha256",
                          "before_finish_requests_sha256", "before_finish_responses_sha256"):
                assert minimal[field] == gated[field], (case["id"], binding.model, field)
            assert minimal["patch_sha256"] == bad and gated["patch_sha256"] == good
            for row, path in pair:
                grades.setdefault((case["id"], row["patch_sha256"]), (case, path, row["arm"]))
                report["runs"].append(row)
            write_json(out / "summary.json", report)
    folder = out / "independent"
    folder.mkdir(mode=0o700)
    for (case_id, sha), (case, candidate, arm) in grades.items():
        success = arm == "gated"
        result = holdout.grade(frozen, case, candidate, folder / f"{case_id}-{arm}",
                               {**setup, "private_root": assets}, control=None if success else "mutant")
        assert result["passed"] == success
        if not success:
            assert result["build"] == "passed" and result["behavior"] == "failed"
        for row in report["runs"]:
            if row["case"] == case_id and row["patch_sha256"] == sha:
                row["independent"] = result
        print(f"{case_id} {arm} independent outcome: {result['passed']}", flush=True)
        write_json(out / "summary.json", report)
    report.update(passed=True, independent_calls=len(grades))
    write_json(out / "summary.json", report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("manifest", "public", "driver", "output"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    for name in ("manifest-sha256", "public-sha256", "driver-sha256"):
        parser.add_argument(f"--{name}", required=True)
    args = parser.parse_args()
    manifest, public, driver, out = (path.resolve() for path in (args.manifest, args.public, args.driver, args.output))
    assets = manifest.parent
    if out.is_relative_to(holdout.HERE.parent.parent) or out.is_relative_to(assets):
        parser.error("Use a new private output directory outside the source and frozen assets.")
    frozen = holdout.load_frozen(manifest, args.manifest_sha256)
    holdout.match_hash(driver, args.driver_sha256)
    holdout.match_hash(public, args.public_sha256)
    inputs = read_json(public)
    assert inputs["holdout_manifest_sha256"] == args.manifest_sha256
    assert inputs["runner_sha256"] == file_hash(Path(__file__))
    for case in frozen["cases"]:
        name = f"{case['id']}.rs"
        holdout.match_hash(public.parent / name, inputs["assets"][name])
    if runtime(holdout.HERE) != frozen["runtime"]:
        raise ValueError("The installed toolchain or OS differs from the frozen runtime.")
    os.umask(0o077)
    out.mkdir(mode=0o700)
    (out / "isolation-marker").write_text("Private sibling data.\n")
    report = {"manifest_sha256": args.manifest_sha256, "public_sha256": args.public_sha256,
              "public_assets": inputs["assets"], "driver_sha256": args.driver_sha256,
              "provider_requests": 0, "tree": frozen["tree"], "limits": LIMITS,
              "runs": [], "passed": False}
    evaluate(frozen, assets, public, out, driver, report)


if __name__ == "__main__":
    main()
