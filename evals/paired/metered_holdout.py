"""Prepare, rehearse, or explicitly authorize the frozen H2 paired comparison."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import os
import shutil
import subprocess
import time

import holdout
import metered_c2 as meter
import phase_a as api
import phase_c as phase
import replay_full_holdout_pair as paired
import replay_holdout_behavior as behavior
from brokered_verification import VerificationBroker
from replay_holdout_pair import reference_actions
from scoped_exchange import ScopedGate
from shared import file_hash, patch, read_json, runtime, write_json


LIMITS = dict(paired.LIMITS, tools=200, seconds=1800)
FROZEN_SHA = "f918ab327356527c132e90b9789daee2ebb7559b5d8150cda04fa5f9999e666e"
PUBLIC_SHA = "2e62ed97f29cf6529f4a23b62a19e05fe5731b1ce91e50cbfad0902e4be6c9a4"
WINDOWS = {
    "gpt-6.2-sol": (1_050_000, 922_000, 128_000),
    "deepseek-flash": (1_048_576, None, 393_216),
    "glm-5.4": (1_000_000, None, 128_000),
}
FOLDER = Path(__file__).resolve().parent
RUNNER = ("metered_holdout.py", "brokered_verification.py", "metered_c2.py", "phase_a.py",
          "replay_full_holdout_pair.py", "replay_holdout_pair.py", "scoped_exchange.py",
          "replay_holdout_recovery.py", "replay_pair_readiness.py", "replay_stage_c.py",
          "replay_structured_holdout.py", "offline_c2_wire.py", "replay_holdout_behavior.py")


def save_summary(out, summary):
    pending = out / "summary.tmp"
    write_json(pending, summary)
    pending.replace(out / "summary.json")


def canonical(plan):
    return json.dumps(plan, sort_keys=True, separators=(",", ":"), ensure_ascii=True,
                      allow_nan=False).encode()


def find_inputs(paths):
    driver, frozen_path, public, output = (Path(paths[key]).resolve() for key in
                                          ("driver", "frozen", "public", "output"))
    if any(output.is_relative_to(path) for path in (FOLDER.parent.parent, frozen_path.parent, public.parent)):
        raise ValueError("Use a private output directory outside the source and frozen inputs.")
    return driver, frozen_path, public, output


def prepare_plan(paths, caps):
    driver, frozen_path, public, output = find_inputs(paths)
    frozen = holdout.load_frozen(frozen_path, FROZEN_SHA)
    holdout.match_hash(public, PUBLIC_SHA)
    public_manifest = read_json(public)
    if public_manifest["holdout_manifest_sha256"] != FROZEN_SHA or runtime(FOLDER) != frozen["runtime"]:
        raise ValueError("The public fixture or installed runtime does not match the freeze.")
    holdout.match_hash(Path(behavior.__file__), public_manifest["runner_sha256"])
    holdout.match_hash(public.parent / f"{paired.CASE}.rs", public_manifest["assets"][f"{paired.CASE}.rs"])
    case, = (item for item in frozen["cases"] if item["id"] == paired.CASE)
    caps = {name: meter.positive_fee(str(cap)) for name, cap in caps.items()}
    models = []
    for index, binding in enumerate(api.BINDINGS):
        models.append({"model": binding.model, "endpoint": f"https://{binding.host}{binding.path}",
                       "protocol": "responses" if binding.responses else "messages",
                       "thinking": "disabled" if binding.responses else meter.thinking_mode(binding),
                       "arm_order": list(paired.ordered_arms(index)),
                       "window": dict(zip(("context_tokens", "input_tokens", "output_tokens"),
                                          WINDOWS[binding.model], strict=True)),
                       "per_arm_fee": str(caps[binding.model]), "currency": binding.currency,
                       "short_tariff_per_million": list(map(str, meter.rate_bound(binding, 1))),
                       "long_tariff_per_million": list(map(str, meter.rate_bound(binding, 1_000_000)))})
    total = {currency: str(sum(2*caps[b.model] for b in api.BINDINGS if b.currency == currency))
             for currency in ("USD", "CNY")}
    plan = {"schema": 1, "case": paired.CASE, "tree": frozen["tree"],
            "paths": {key: str(path) for key, path in zip(
                ("driver", "frozen", "public", "output"), (driver, frozen_path, public, output), strict=True)},
            "inputs_sha256": {"driver": file_hash(driver), "frozen": FROZEN_SHA, "public": PUBLIC_SHA},
            "case_write_paths": case["paths"], "public_asset_sha256": public_manifest["assets"][f"{paired.CASE}.rs"],
            "runtime": frozen["runtime"], "runner_sha256": {name: file_hash(FOLDER / name) for name in RUNNER},
            "profiles": paired.PROFILES, "limits_per_arm": LIMITS, "models": models,
            "maximum_spend": total, "automatic_retries": False, "stop_batch_on_unsettled_usage": True}
    return plan, frozen, case


def check_plan(path):
    envelope = read_json(path)
    original = envelope["plan"]
    current, frozen, case = prepare_plan(original["paths"], {row["model"]: row["per_arm_fee"]
                                                            for row in original["models"]})
    digest = api.digest(canonical(current))
    if original != current or digest != envelope["sha256"]:
        raise ValueError("The candidate, configuration or runner changed after planning.")
    return original, digest, frozen, case


def validate_run_start(run, profile, model, limits):
    bound, budget = run["model"], run["budget"]
    expected_budget = {"steps": limits["steps"], "tools": limits["tools"],
                       "seconds": limits["seconds"], "output_tokens": limits["output_per_request"],
                       "task_tokens": limits["input"] + limits["output"]}
    window = budget["model_policy"]["window"]
    if (run["profile"] != profile or run["granted_commands"] or bound.get("api_key_env") is not None
            or any(bound[key] != model[key] for key in ("model", "endpoint"))
            or bound["provider"] != model["protocol"]
            or bound.get("thinking", "disabled") != model["thinking"]
            or any(budget[key] != value for key, value in expected_budget.items())
            or any(window[key] != value for key, value in model["window"].items())):
        raise api.StopStage("effective_run_configuration_changed")


class PlannedArm(paired.FullHoldoutArm):
    def exchange(self, packet):
        if "request" in packet and self.gate.attempts == 0:
            run, = (row["run"] for row in self.events if row["kind"] == "run_started")
            validate_run_start(run, self.expected_profile, self.expected_model, self.limits)
        return super().exchange(packet)


def make_trial(root, binding, name, plan, frozen, case, driver, setup, transport, resolved):
    paths = plan["paths"]
    assets = Path(paths["frozen"]).parent
    public = Path(paths["public"])
    task, rules, protected = paired.prepare_contract(root, frozen, assets, case, binding, name, setup, public)
    fixture = read_json(root / "case.json")
    limits = plan["limits_per_arm"]
    fixture.update(steps=limits["steps"], tools=limits["tools"], seconds=limits["seconds"],
                   tokens=limits["input"] + limits["output"], output_tokens=limits["output_per_request"])
    write_json(root / "case.json", fixture)
    model, = (model for model in plan["models"] if model["model"] == binding.model)
    gate = ScopedGate(binding, api.D(model["per_arm_fee"]), limits)
    arm = PlannedArm(case["id"], name, root, limits, gate, time.monotonic() + limits["seconds"],
                     transport=transport, binding=binding, allowed_paths=frozenset(case["paths"]),
                     resolved_model=resolved)
    arm.expected_model, arm.expected_profile = model, plan["profiles"][name]
    arm.verifier = VerificationBroker(root, driver, setup, protected, (assets, public.parent))
    return arm, task, rules, protected


def run_trial(arm, task, rules, protected, driver, setup):
    result, code, stop = None, None, None
    try:
        result, code = paired.drive_scoped(arm, driver, setup, rules)
        stop = arm.stop or ("candidate_stopped_without_report" if code != 0 or result is None else None)
    except (api.StopStage, phase.ArmLimit) as exc:
        stop = str(exc)
    except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
        stop = arm.stop or f"evaluation_transport_error:{type(exc).__name__}"
    if any(file_hash(path) != digest for path, digest in protected.items()):
        stop = stop or "protected_verification_input_changed"
    gate = arm.gate
    if result is not None and (result["unmeasured_requests"] or result["token_budget_overrun"]
                               or result["known_tokens"] != gate.input + gate.output):
        stop = stop or "candidate_meter_mismatch"
    candidate = arm.root / "candidate.patch"
    candidate.write_bytes(patch(arm.root / "repo"))
    row = {"model": arm.binding.model, "arm": arm.name, "resolved_model": arm.resolved_model,
           "driver_exit": code, "stage_stop": stop, "outcome": result["outcome"] if result else None,
           "requests": gate.attempts, "input_tokens": gate.input, "output_tokens": gate.output,
           "settled_fee_upper_bound": str(gate.cost), "held_fee": str(gate.pending[2]) if gate.pending else None,
           "currency": arm.binding.currency, "patch_bytes": candidate.stat().st_size,
           "patch_sha256": file_hash(candidate), "request_receipts": arm.receipts,
           **phase.event_metrics(arm.events)}
    if result and not stop:
        row["contract"] = dict(paired.metrics(arm, task, result), arm=arm.name)
    write_json(arm.root / "result.json", row)
    return row, candidate


def execute_serial(plan, run_trial, on_result):
    """Each started trial settles before advancing; a fatal stop leaves later arms unstarted."""
    runs = []
    for model in plan["models"]:
        resolved = None
        for arm in model["arm_order"]:
            row, candidate = run_trial(model["model"], arm, resolved)
            runs.append((row, candidate))
            on_result(row)
            if row["stage_stop"]:
                return runs
            resolved = row["resolved_model"]
    return runs


def inspect_pairs(runs):
    by_model = {}
    for row in runs:
        if "contract" in row:
            by_model.setdefault(row["model"], []).append(row["contract"])
    for pair in by_model.values():
        if len(pair) == 2:
            paired.compare_pair(pair)


def grading_status(grade):
    if grade["passed"]:
        return "passed"
    unconfirmed = {"timeout", "launch_error", "missing_execution",
                   "unclassified_failure", "inconsistent_result"}
    if any(grade.get(check) in unconfirmed for check in
           ("build", "format", "lint", "regressions", "behavior")):
        return "unconfirmed"
    return "failed"


def finish_grading(out, summary, pairs, frozen, case, setup, assets):
    grades = {}
    grading = out / "independent"
    grading.mkdir(mode=0o700)
    for row, candidate in pairs:
        digest = row["patch_sha256"]
        if digest not in grades:
            # The frozen CLI fixtures include TMPDIR in model requests. Keep
            # the digest in the report without adding it to the grader's TMPDIR.
            slot = grading / f"g{len(grades) + 1:02d}"
            grade = holdout.grade(frozen, case, candidate, slot, {**setup, "private_root": assets})
            grades[digest] = (slot.relative_to(out).as_posix(), grade)
        row["independent_directory"], row["independent"] = grades[digest]
        row["independent_status"] = grading_status(row["independent"])
        row["complete_delivery"] = row["outcome"] == "completed" and row["independent_status"] == "passed"
        row["false_completion"] = row["outcome"] == "completed" and row["independent_status"] == "failed"
        save_summary(out, summary)


def approved_transport(binding, body, path, remaining):
    return api.send(binding, body, path, remaining)


def run_comparison(plan, digest, frozen, case, out, *, offline, evidence_hash=None):
    out.mkdir(mode=0o700)
    write_json(out / "manifest.json", {"plan": plan, "sha256": digest})
    driver = out / "candidate-driver"
    shutil.copyfile(plan["paths"]["driver"], driver)
    holdout.match_hash(driver, plan["inputs_sha256"]["driver"])
    driver.chmod(0o500)
    setup = holdout.prepare_environment(out)
    assets = Path(plan["paths"]["frozen"]).parent
    bindings = {binding.model: binding for binding in api.BINDINGS}
    summary = {"manifest_sha256": digest, "offline": offline, "planned_arms": 2 * len(bindings), "runs": []}
    if evidence_hash:
        summary["preflight_report_sha256"] = evidence_hash
    if offline:
        actions, reference = reference_actions(frozen, case, assets, out, "reference")

    def trial(model, name, resolved):
        binding = bindings[model]
        root = out / model / name
        transport = None if offline else approved_transport
        arm, task, rules, protected = make_trial(root, binding, name, plan, frozen, case,
                                                driver, setup, transport, resolved)
        if offline:
            arm.transport = paired.ScriptedTask(arm, actions, candidate=name == "jiguang")
        return run_trial(arm, task, rules, protected, driver, setup)

    def collect(row):
        summary["runs"].append(row)
        summary["spend"] = {
            currency: {
                "settled_upper_bound": str(sum(api.D(item["settled_fee_upper_bound"]) for item in summary["runs"]
                                                if item["currency"] == currency)),
                "unsettled_reservations": str(sum(api.D(item["held_fee"]) for item in summary["runs"]
                                                  if item["currency"] == currency and item["held_fee"] is not None)),
            }
            for currency in ("USD", "CNY")
        }
        save_summary(out, summary)

    if offline:
        # Local Cargo sandboxes are independent. The paid stage stays serial.
        with ThreadPoolExecutor(max_workers=len(bindings)) as pool:
            groups = [pool.submit(execute_serial, {"models": [model]}, trial, lambda _: None)
                      for model in plan["models"]]
            pairs = [item for group in groups for item in group.result()]
        for row, _ in pairs:
            collect(row)
    else:
        pairs = execute_serial(plan, trial, collect)
    started = {(row["model"], row["arm"]) for row in summary["runs"]}
    summary["unstarted_arms"] = [{"model": model["model"], "arm": name}
                                 for model in plan["models"] for name in model["arm_order"]
                                 if (model["model"], name) not in started]
    inspect_pairs(summary["runs"])
    finish_grading(out, summary, pairs, frozen, case, setup, assets)
    complete = len(pairs) == summary["planned_arms"] and all(
        not row["stage_stop"] and row["complete_delivery"] for row, _ in pairs)
    summary["passed"] = complete and (not offline or all(row["patch_sha256"] == reference for row, _ in pairs))
    save_summary(out, summary)
    return 0 if summary["passed"] else 1


def validate_preflight(evidence, plan, digest):
    if (not evidence.get("offline") or evidence.get("manifest_sha256") != digest
            or not evidence.get("passed")):
        raise ValueError("The matching offline preflight has not passed.")
    expected = [(model["model"], name) for model in plan["models"] for name in model["arm_order"]]
    rows = evidence["runs"]
    if ([(row["model"], row["arm"]) for row in rows] != expected
            or any(row["stage_stop"] or row["held_fee"] is not None
                   or not row["complete_delivery"] or not row["independent"]["passed"] for row in rows)):
        raise ValueError("The preflight must prove every planned arm under its current budget.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    draft = modes.add_parser("plan")
    for name in ("driver", "frozen", "public", "output", "plan"):
        draft.add_argument(f"--{name}", required=True, type=Path)
    draft.add_argument("--sol-usd", default="5", type=meter.positive_fee)
    draft.add_argument("--flash-usd", default="1", type=meter.positive_fee)
    draft.add_argument("--glm-cny", default="12", type=meter.positive_fee)
    offline = modes.add_parser("preflight")
    live = modes.add_parser("run")
    for command in (offline, live):
        command.add_argument("--plan", required=True, type=Path)
    offline.add_argument("--output", required=True, type=Path)
    live.add_argument("--approved-manifest", required=True)
    live.add_argument("--preflight", required=True, type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    if args.mode == "plan":
        caps = dict(zip((b.model for b in api.BINDINGS), (args.sol_usd, args.flash_usd, args.glm_cny), strict=True))
        plan, _, _ = prepare_plan(vars(args), caps)
        digest = api.digest(canonical(plan))
        with args.plan.open("x") as destination:
            destination.write(api.wire({"plan": plan, "sha256": digest}).decode() + "\n")
        print(digest)
        return 0
    plan, digest, frozen, case = check_plan(args.plan)
    if args.mode == "preflight":
        out = args.output.resolve()
        if out == Path(plan["paths"]["output"]):
            parser.error("Use a separate directory for the offline preflight.")
        find_inputs(dict(plan["paths"], output=str(out)))
        return run_comparison(plan, digest, frozen, case, out, offline=True)
    if args.approved_manifest != digest:
        parser.error("The approved digest must match the exact execution plan.")
    validate_preflight(read_json(args.preflight), plan, digest)
    if any(not os.getenv(binding.key_env, "").strip() for binding in api.BINDINGS):
        parser.error("The three selected model credentials must be available.")
    return run_comparison(plan, digest, frozen, case, Path(plan["paths"]["output"]), offline=False,
                          evidence_hash=file_hash(args.preflight))


if __name__ == "__main__":
    raise SystemExit(main())
