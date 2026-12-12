"""Replay settled H4 writes and verification under an offline context limit."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil

from audit_holdout_delivery import audit_comparison, scan_run
from brokered_verification import VerificationBroker
import holdout
import metered_holdout as meter
import phase_a as api
import replay_h4_pair as h4
from replay_pair_readiness import recorded_task
from replay_structured_holdout import presented_strings
from shared import file_hash, read_json, write_json


# In the full-window control, requests 4 and 5 admit the first two writes.
# Their input estimates plus output reservation and margin fit here, while
# request 6 exceeds this limit for each of the three bindings.
WINDOW_TOKENS = 49_800


def prepare(configuration, control, output, *, window_tokens=WINDOW_TOKENS):
    sealed = read_json(control / "manifest.json")
    paths = sealed["plan"]["paths"]
    base, frozen, case, criterion = h4.prepare_plan(configuration, paths["frozen"], paths["public"], control)
    if sealed != {"plan": base, "sha256": api.digest(meter.canonical(base))}:
        raise ValueError("The control is not the canonical full-window H4 preflight.")
    meter.validate_preflight(read_json(control / "summary.json"), base, sealed["sha256"])
    control_audit = audit_comparison(control, sealed["sha256"])
    if not control_audit["offline"] or any(row["trace"] != "matched" for row in control_audit["runs"]):
        raise ValueError("The stress comparison requires six matched offline control ledgers.")
    output = meter.find_inputs(dict(paths, output=output))[3]
    if output == control or output.is_relative_to(control):
        raise ValueError("Use a separate output directory for the pressure run.")
    if not 0 < window_tokens <= min(model["window"]["context_tokens"] for model in base["models"]):
        raise ValueError("The stress window must fit every bound model.")
    driver = control / "candidate-driver"
    holdout.match_hash(driver, base["inputs_sha256"]["driver"])
    plan = dict(base, paths=dict(paths, output=str(output), driver=str(driver)),
                models=[dict(model, window=dict(model["window"], context_tokens=window_tokens))
                        for model in base["models"]],
                runner_sha256=dict(base["runner_sha256"], **{Path(__file__).name: file_hash(Path(__file__))}),
                window_stress={"context_tokens": window_tokens,
                               "control_manifest_sha256": sealed["sha256"]})
    return plan, frozen, case, criterion


def window_checkpoint_in_request(path, through_exchange):
    for text in presented_strings(read_json(path)):
        if '"context_checkpoint"' not in text:
            continue
        try:
            fields = json.loads(text)
        except ValueError:
            continue
        if isinstance(fields, dict) and fields.get("context_checkpoint", {}).get("through_exchange") == through_exchange:
            return True
    return False


def window_evidence(root, events, task, window_tokens):
    _, writes, _, _ = scan_run(events, task)
    model_starts = [event for event in events if event["kind"] == "model_started"]
    reservations = [event["token_reservation"] for event in model_starts]
    margin = min(window_tokens // 100, 8_192)
    reserved_with_margin = max(item["input"]["tokens"] + item["output_tokens"] + margin
                               for item in reservations)
    checkpoints = []
    for event in events:
        if event["kind"] != "context_checkpointed":
            continue
        cut = event["checkpoint"]
        following = next((row for row in model_starts if row["seq"] > event["seq"]), None)
        attempt = following["attempt"] if following else None
        on_wire = attempt is not None and window_checkpoint_in_request(
            root / f"request-{attempt:02}.json", cut["through_exchange"]
        )
        checkpoints.append({"seq": event["seq"], "reason": cut["reason"],
                            "through_exchange": cut["through_exchange"], "sent_at_attempt": attempt,
                            "present_in_native_request": on_wire,
                            "writes_before": sum(write["seq"] < event["seq"] for write in writes),
                            "writes_after": sum(write["seq"] > event["seq"] for write in writes)})
    return {"max_reserved_tokens_with_margin": reserved_with_margin, "checkpoints": checkpoints}


def drive_window(plan, frozen, case, criterion):
    window_tokens = plan["window_stress"]["context_tokens"]
    out = Path(plan["paths"]["output"])
    out.mkdir(mode=0o700)
    digest = api.digest(meter.canonical(plan))
    write_json(out / "manifest.json", {"plan": plan, "sha256": digest})
    driver = out / "candidate-driver"
    shutil.copyfile(plan["paths"]["driver"], driver)
    holdout.match_hash(driver, plan["inputs_sha256"]["driver"])
    driver.chmod(0o500)
    setup = holdout.prepare_environment(out)
    assets = Path(plan["paths"]["frozen"]).parent
    public = Path(plan["paths"]["public"]).parent
    actions, reference_sha = h4.reference_actions(frozen, case, assets, out, "reference")
    archive = assets / "base.tar"
    reference = h4.applied_tree(archive, frozen["tree"], case, assets / case["assets"] / "reference.patch", out)
    bindings = {binding.model: binding for binding in api.BINDINGS}

    def trial(model, name):
        root = out / model["model"] / name
        arm, task, rules, protected = h4.prepare_trial(root, bindings[model["model"]], name, plan,
                                                        frozen, case, criterion, driver, setup, None)
        file = root / "case.json"
        fixture = read_json(file)
        fixture["context_window_tokens"] = window_tokens
        write_json(file, fixture)
        protected[file] = file_hash(file)
        arm.verifier = VerificationBroker(root, driver, setup, protected, (assets, public))
        arm.transport = h4.ScriptedExport(arm, actions, criterion)
        row, candidate = meter.run_trial(arm, task, rules, protected, driver, setup)
        if recorded_task(root, task["id"]) != task:
            raise ValueError("The recorded task differs from the frozen contract.")
        row["window_evidence"] = window_evidence(root, arm.events, task, window_tokens)
        write_json(root / "result.json", row)
        return row, candidate

    def pair(model):
        return [trial(model, name) for name in model["arm_order"]]

    with ThreadPoolExecutor(max_workers=len(bindings)) as pool:
        pairs = [entry for group in pool.map(pair, plan["models"]) for entry in group]
    runs = [row for row, _ in pairs]
    summary = {"manifest_sha256": digest, "offline": True, "model_service_requests": 0,
               "planned_arms": len(pairs), "runs": runs, "unstarted_arms": [],
               "reference_patch_sha256": reference_sha, "reference_tree": reference}
    meter.save_summary(out, summary)
    meter.inspect_pairs(runs)
    meter.finish_grading(out, summary, pairs, frozen, case, setup, assets)
    h4.recorded_candidate_trees(pairs, archive, frozen["tree"], case, out)
    harness = [row for row in runs if row["arm"] == "jiguang"]
    summary["passed"] = all(row["complete_delivery"] and row.get("candidate_tree") == reference
                            and any(cut["reason"] == "model_window" and cut["present_in_native_request"]
                                    and cut["writes_before"] and cut["writes_after"]
                                    for cut in row["window_evidence"]["checkpoints"])
                            for row in harness)
    summary["passed"] &= all(row["window_evidence"]["max_reserved_tokens_with_margin"] <= window_tokens
                             for row in runs)
    meter.save_summary(out, summary)
    audit = audit_comparison(out, digest)
    if any(row["trace"] != "matched" for row in audit["runs"]):
        raise ValueError("The stress comparison must retain complete, matching ledgers.")
    write_json(out / "audit.json", audit)
    return summary["passed"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("configuration", "control", "output"):
        parser.add_argument(f"--{option}", required=True, type=Path)
    parser.add_argument("--context-window-tokens", type=int, default=WINDOW_TOKENS)
    args = parser.parse_args()
    os.umask(0o077)
    return 0 if drive_window(*prepare(args.configuration, args.control.resolve(), args.output,
                                      window_tokens=args.context_window_tokens)) else 1


if __name__ == "__main__":
    raise SystemExit(main())
