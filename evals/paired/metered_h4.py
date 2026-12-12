"""Pin or explicitly authorize the H4 real-model comparison after offline acceptance."""

import argparse
import ast
import os
from pathlib import Path
import shutil
import subprocess

from audit_holdout_delivery import audit_comparison
from h4_journal import audit_ledger
import holdout
import metered_holdout as meter
import phase_a as api
import replay_h4_pair as h4
from replay_pair_readiness import recorded_task
from shared import file_hash, read_json, write_json


def local_runner_hashes(folder=meter.FOLDER):
    """Bind every same-directory Python import reached from the H4 entry point."""
    pending = [Path(__file__).name]
    pinned = {}
    while pending:
        name = pending.pop()
        if name in pinned:
            continue
        content = (folder / name).read_bytes()
        pinned[name] = api.digest(content)
        for node in ast.walk(ast.parse(content, filename=name)):
            if isinstance(node, ast.Import):
                modules = [alias.name for alias in node.names]
            elif isinstance(node, ast.ImportFrom) and not node.level:
                modules = [node.module]
            else:
                continue
            for module in modules:
                candidate = module.split(".", 1)[0] + ".py"
                if (folder / candidate).is_file():
                    pending.append(candidate)
    return pinned


def prepare_plan(configuration, preflight, output):
    configuration, preflight = (Path(path).resolve(strict=True) for path in (configuration, preflight))
    envelope = read_json(preflight / "manifest.json")
    replay = envelope["plan"]
    expected, frozen, case, criterion = h4.prepare_plan(
        configuration, replay["paths"]["frozen"], replay["paths"]["public"], preflight
    )
    preflight_sha = api.digest(meter.canonical(expected))
    if replay != expected or envelope["sha256"] != preflight_sha:
        raise ValueError("The H4 preflight does not match the current frozen configuration.")
    summary_path = preflight / "summary.json"
    summary_sha = file_hash(summary_path)
    evidence = read_json(summary_path)
    meter.validate_preflight(evidence, replay, preflight_sha)
    audit = audit_comparison(preflight, preflight_sha)
    if (evidence["model_service_requests"] != 0 or audit["unstarted_arms"]
            or audit["source_summary_sha256"] != summary_sha
            or any(arm["trace"] != "matched" or arm["independent_status"] != "passed"
                   for arm in audit["runs"])):
        raise ValueError("H4 requires six independently graded offline arms with matching ledgers.")
    driver, _, _, output = meter.find_inputs(dict(
        replay["paths"], driver=preflight / "candidate-driver", output=output
    ))
    if output.is_relative_to(preflight) or preflight.is_relative_to(output):
        raise ValueError("The live output must be separate from the sealed offline evidence.")
    plan = dict(
        replay, offline_only=False,
        paths=dict(replay["paths"], driver=str(driver), output=str(output),
                   configuration=str(configuration), preflight=str(preflight)),
        preflight={"manifest_sha256": preflight_sha, "summary_sha256": summary_sha},
        runner_sha256=dict(replay["runner_sha256"], **local_runner_hashes()),
    )
    return plan, frozen, case, criterion


def check_plan(path, approved=None):
    envelope = read_json(path)
    original = envelope["plan"]
    digest = api.digest(meter.canonical(original))
    if envelope["sha256"] != digest or (approved is not None and approved != digest):
        raise ValueError("The approved digest must match the H4 execution plan.")
    paths = original["paths"]
    current, frozen, case, criterion = prepare_plan(paths["configuration"], paths["preflight"], paths["output"])
    if original != current:
        raise ValueError("H4 execution inputs or offline evidence changed after planning.")
    return original, digest, frozen, case, criterion


def spend(runs, currency):
    settled = sum((api.D(row["settled_fee_upper_bound"]) for row in runs
                   if row["currency"] == currency), api.D(0))
    pending = sum((api.D(row["held_fee"]) for row in runs
                   if row["currency"] == currency and row["held_fee"] is not None), api.D(0))
    return {"settled_upper_bound": str(settled), "unsettled_reservations": str(pending)}


def run_comparison(plan, digest, frozen, case, criterion, transport):
    out = Path(plan["paths"]["output"])
    out.mkdir(mode=0o700)
    write_json(out / "manifest.json", {"plan": plan, "sha256": digest})
    driver = out / "candidate-driver"
    shutil.copyfile(plan["paths"]["driver"], driver)
    holdout.match_hash(driver, plan["inputs_sha256"]["driver"])
    driver.chmod(0o500)
    setup = holdout.prepare_environment(out)
    assets = Path(plan["paths"]["frozen"]).parent
    bindings = {binding.model: binding for binding in api.BINDINGS}
    expected = [(row["model"], name) for row in plan["models"] for name in row["arm_order"]]
    runs, pairs = [], []
    summary = {"manifest_sha256": digest, "offline": False, "planned_arms": len(expected),
               "runs": runs, "stage_stop": None, "transport_dispatches": 0}

    def send(binding, body, path, remaining):
        summary["transport_dispatches"] += 1
        return transport(binding, body, path, remaining)

    def trial(model, name, resolved):
        root = out / model / name
        arm, task, rules, protected = h4.prepare_trial(
            root, bindings[model], name, plan, frozen, case, criterion, driver, setup, resolved
        )
        arm.transport = send
        row, candidate = meter.run_trial(arm, task, rules, protected, driver, setup)
        if row["stage_stop"] is None:
            try:
                if recorded_task(root, task["id"]) != task:
                    raise ValueError("Task registration differs from the frozen contract.")
            except (OSError, ValueError) as exc:
                row["stage_stop"] = "recorded_task_unconfirmed"
                (root / "task-verification-error.txt").write_text(str(exc))
                write_json(root / "result.json", row)
        pairs.append((row, candidate))
        return row, candidate

    def collect(row):
        runs.append(row)
        summary["stage_stop"] = row["stage_stop"]
        summary["spend"] = {currency: spend(runs, currency) for currency in plan["maximum_spend"]}
        meter.save_summary(out, summary)

    try:
        meter.execute_serial(plan, trial, collect)
        meter.inspect_pairs(runs)
    except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
        summary["stage_stop"] = summary["stage_stop"] or f"evaluation_error:{type(exc).__name__}"
        (out / "evaluation-error.txt").write_text(str(exc))
    started = {(row["model"], row["arm"]) for row in runs}
    summary["unstarted_arms"] = [{"model": model, "arm": arm} for model, arm in expected
                                 if (model, arm) not in started]
    summary["spend"] = {currency: spend(runs, currency) for currency in plan["maximum_spend"]}
    meter.save_summary(out, summary)
    meter.finish_grading(out, summary, pairs, frozen, case, setup, assets)
    summary["batch_finished"] = not summary["stage_stop"] and not summary["unstarted_arms"]
    summary["all_delivered"] = summary["batch_finished"] and all(row["complete_delivery"] for row in runs)
    meter.save_summary(out, summary)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    draft = modes.add_parser("plan")
    for arg in ("configuration", "preflight", "output", "plan"):
        draft.add_argument(f"--{arg}", required=True, type=Path)
    validate = modes.add_parser("validate")
    validate.add_argument("--plan", required=True, type=Path)
    audit = modes.add_parser("audit-ledger")
    audit.add_argument("--output", required=True, type=Path, help="Existing H4 execution directory")
    run = modes.add_parser("run")
    run.add_argument("--plan", required=True, type=Path)
    run.add_argument("--approved-manifest", required=True)
    args = parser.parse_args()
    os.umask(0o077)
    try:
        if args.mode == "plan":
            plan, _, _, _ = prepare_plan(args.configuration, args.preflight, args.output)
            digest = api.digest(meter.canonical(plan))
            with args.plan.open("x") as destination:
                json_text = api.wire({"plan": plan, "sha256": digest}).decode()
                destination.write(json_text + "\n")
            print(digest)
            return 0
        if args.mode == "audit-ledger":
            print(api.wire(audit_ledger(args.output)).decode())
            return 0
        prepared = check_plan(args.plan, getattr(args, "approved_manifest", None))
        if args.mode == "validate":
            print(prepared[1])
            return 0
        if any(not os.getenv(binding.key_env, "").strip() for binding in api.BINDINGS):
            raise ValueError("All three selected model credentials are required.")
        summary = run_comparison(*prepared, transport=meter.approved_transport)
        return 0 if summary["batch_finished"] else 1
    except (ValueError, OSError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    raise SystemExit(main())
