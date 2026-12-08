"""Prepare or execute an explicitly approved three-model run on frozen C2."""
import argparse
from dataclasses import dataclass
from decimal import Decimal, InvalidOperation
import json
import os
from pathlib import Path
import shutil
import time

import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from phase_c_solution import FROZEN_SHA256, PROFILE, load_freeze

LIMITS = dict(phase.CASES["C2"], steps=1_000)
del LIMITS["arms"]
SCENARIOS = ("compile_repair", "solution_revision")
SOURCE_FILES = ("metered_c2.py", "phase_a.py", "phase_c.py", "phase_c_solution.py",
                "phase_c_judge.py")


def rate_bound(binding, input_tokens):
    if not binding.responses:
        return binding.tariff
    # Standard 12-hour cache creation is the most expensive published input category.
    ordinary, cached, _, output = binding.tariff
    rates = ordinary, cached, Decimal("5"), output
    if input_tokens > 272_000:
        return tuple(2 * rate for rate in rates[:3]) + (Decimal("1.5") * output,)
    return rates


def thinking_mode(binding):
    return "enabled" if binding.model == "deepseek-flash" else "disabled"


def standard_request(binding, request, *, allow_flash_focus=False):
    if request.get("model") != binding.model or request.get("stream") is not True:
        raise api.StopStage("binding_or_stream_changed")
    if binding.responses:
        tools = request.get("tools", [])
        if any(tool.get("type") != "function" for tool in tools):
            raise api.StopStage("hosted_tool_not_authorized")
        if (request.get("background") or request.get("previous_response_id")
                or request.get("conversation") or request.get("store", False) is not False):
            raise api.StopStage("provider_history_not_authorized")
        if request.get("service_tier", "default") != "default":
            raise api.StopStage("service_tier_changed")
        return dict(request, service_tier="default", store=False)
    thinking = (request.get("thinking") or {}).get("type")
    if thinking != thinking_mode(binding) and not (
        allow_flash_focus and focused_flash_request(binding, request, thinking)
    ):
        raise api.StopStage("thinking_changed")
    if any(tool.get("type", "custom") != "custom" for tool in request.get("tools", [])):
        raise api.StopStage("hosted_tool_not_authorized")
    return request


def focused_flash_request(binding, request, thinking):
    if binding.model != "deepseek-flash" or thinking != "disabled":
        return False
    tools = request.get("tools", [])
    actions = [tool.get("name") for tool in tools
               if tool.get("name") != "request_input"]
    return not tools or (
        len(actions) == 1 and actions[0] in ("edit_file", "edit_lines", "edit_line_ranges", "create_file")
    )


@dataclass
class Gate:
    binding: api.Binding
    limit: Decimal
    limits: dict
    attempts: int = 0
    input: int = 0
    output: int = 0
    cost: Decimal = Decimal(0)
    pending: tuple | None = None

    def normalize(self, request):
        return standard_request(self.binding, request)

    def reserve(self, request, estimate):
        if self.pending is not None:
            raise api.StopStage("unknown_usage_reservation_held")
        body = api.wire(self.normalize(request))
        if api.counter(estimate) is None:
            raise api.StopStage("invalid_input_estimate")
        inp = max(estimate, len(body) + api.FRAMING_ALLOWANCE)
        out = api.counter(request.get("max_output_tokens" if self.binding.responses else "max_tokens"))
        if (self.attempts >= self.limits["steps"] or out is None
                or not 1 <= out <= self.limits["output_per_request"]):
            raise api.StopStage("per_request_or_attempt_cap")
        if self.input + inp > self.limits["input"] or self.output + out > self.limits["output"]:
            raise api.StopStage("directional_token_cap")
        rate = rate_bound(self.binding, inp)
        fee = (inp * max(rate[:3]) + out * rate[3]) / 1_000_000
        if self.cost + fee > self.limit:
            raise api.StopStage("currency_cap")
        self.pending = inp, out, fee
        self.attempts += 1
        return body, self.pending

    def settle(self, usage):
        if usage is None:
            raise api.StopStage("missing_total_usage")
        inp, out, reserved = self.pending
        amount, _ = usage.cost(rate_bound(self.binding, usage.input))
        self.pending = None
        self.input += usage.input
        self.output += usage.output
        self.cost += amount
        exceeds = (usage.input > inp or usage.output > out
                   or amount > reserved or self.cost > self.limit)
        # Flash is metered at the peak tariff even off-peak. OpenAI uses the
        # longer supported retention rate for cache creation.
        return amount, "public_tariff_upper_bound", exceeds


def verify_preflight(paths, driver_digest):
    expected = {(binding.model, scenario) for binding in api.BINDINGS for scenario in SCENARIOS}
    received = {}
    for path in paths:
        data = json.loads(path.read_bytes())
        if (data.get("freeze_sha256") != FROZEN_SHA256 or data.get("driver_sha256") != driver_digest
                or data.get("remote_requests") != 0):
            raise ValueError("Each offline report must match the frozen task and exact driver.")
        for row in data["runs"]:
            key = (row.get("model"), row.get("scenario"))
            if key not in expected or key in received:
                raise ValueError("Expected one offline result per model and scenario.")
            grade = row["independent"]
            checks = grade["checks"]
            behavior = checks["hidden_behavior"]
            if row["scenario"] == "solution_revision" and not data.get("metered_preflight"):
                raise ValueError("Solution revision requires a metered offline run for each model.")
            if (row.get("outcome") != "completed" or not row.get("path_confirmed")
                    or not row.get("argument_recovery") or not grade["passed"]
                    or len(behavior) != 11 or not all(behavior.values())
                    or not all(checks[item] for item in ("format", "clippy", "regression", "build"))):
                raise ValueError(f"Offline acceptance failed for {key}.")
            policy, = row["policies"]
            received[key] = policy["window"]
    if set(received) != expected:
        raise ValueError("Both offline scenarios must pass for each of the three models.")
    return received


def manifest(driver, evidence, caps):
    driver_digest = api.digest(driver.read_bytes())
    windows = verify_preflight(evidence, driver_digest)
    models = []
    for binding in api.BINDINGS:
        window = windows[(binding.model, SCENARIOS[0])]
        if window != windows[(binding.model, SCENARIOS[1])]:
            raise ValueError("Model window differs between the two offline scenarios.")
        endpoint = f"https://{binding.host}{binding.path}"
        models.append({"model": binding.model, "endpoint": endpoint, "window": window,
                       "protocol": "responses" if binding.responses else "messages",
                       "thinking": None if binding.responses else thinking_mode(binding),
                       "service_tier": "default" if binding.responses else None,
                       "max_fee": str(caps[binding.model]), "currency": binding.currency})
    totals = {currency: str(sum((caps[binding.model] for binding in api.BINDINGS
                                 if binding.currency == currency), Decimal(0)))
              for currency in ("USD", "CNY")}
    folder = Path(__file__).resolve().parent
    sources = {name: api.digest((folder / name).read_bytes()) for name in SOURCE_FILES}
    return {"stage": "three_model_frozen_C2_v1", "profile": PROFILE,
            "freeze_sha256": FROZEN_SHA256, "driver_sha256": driver_digest,
            "runner_sha256": sources, "offline_sha256": sorted(api.digest(path.read_bytes()) for path in evidence),
            "limits": LIMITS, "spend_limits": totals, "runs": models}


def fixture(config, binding):
    return {**config["cases"]["C2"]["fixture"], "model": binding.model,
            "minimal": False, "profile": PROFILE, "steps": LIMITS["steps"],
            "tools": LIMITS["tools"], "seconds": LIMITS["seconds"],
            "tokens": LIMITS["input"] + LIMITS["output"], "output_tokens": LIMITS["output_per_request"]}


def run_arm(config, driver, out, binding, limit, transport):
    root = out / binding.model
    phase.initialize(root, Path(config["cases"]["C2"]["source"]), fixture(config, binding))
    gate = Gate(binding, limit, LIMITS)
    arm = phase.Arm("C2", binding.model, root, LIMITS, gate, time.monotonic()+LIMITS["seconds"],
                    transport=transport, binding=binding)
    result = {"model": binding.model, "currency": binding.currency, "stage_stop": None}
    try:
        report, code = phase.drive(arm, driver, judge.setup_from(config))
        result.update(outcome=report["outcome"] if report else None, driver_exit=code, stop=arm.stop)
        if report is None or arm.stop:
            result["stage_stop"] = arm.stop or "missing_driver_report"
    except api.StopStage as error:
        result["stage_stop"] = str(error)
    finally:
        result.update(input_tokens=gate.input, output_tokens=gate.output,
                      fee_upper_bound=str(gate.cost),
                      held_fee=str(gate.pending[2]) if gate.pending else None,
                      requests=arm.receipts, metrics=phase.event_metrics(arm.events))
        api.save_json(root / "result.json", result)
    # The sandboxed driver has exited before the independent judge opens any patch.
    patch = judge.capture_patch(root / "repo", "C2")
    (root / "candidate.patch").write_bytes(patch)
    result["patch_sha256"] = api.digest(patch)
    result["independent"] = judge.grade("C2", config,
                                       judge.private_grading_root(config, "C2", binding.model), patch)
    result["complete_delivery"] = result.get("outcome") == "completed" and result["independent"]["passed"]
    api.save_json(root / "result.json", result)
    return result


def positive_fee(value):
    try:
        number = Decimal(value)
    except InvalidOperation as error:
        raise argparse.ArgumentTypeError("Expected a positive fee amount.") from error
    if not number.is_finite() or number <= 0:
        raise argparse.ArgumentTypeError("Expected a positive fee amount.")
    return number


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "driver"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--offline", type=Path, action="append", required=True)
    parser.add_argument("--sol-usd", type=positive_fee, required=True)
    parser.add_argument("--flash-usd", type=positive_fee, required=True)
    parser.add_argument("--glm-cny", type=positive_fee, required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--approved-manifest")
    args = parser.parse_args()
    config = load_freeze(args.freeze)
    caps = dict(zip((binding.model for binding in api.BINDINGS),
                    (args.sol_usd, args.flash_usd, args.glm_cny), strict=True))
    driver = args.driver.resolve(strict=True)
    plan = manifest(driver, args.offline, caps)
    digest = api.digest(api.wire(plan))
    if args.approved_manifest is None and args.output is None:
        print(json.dumps({"manifest": plan, "sha256": digest}, indent=2))
        return 0
    if args.approved_manifest != digest or args.output is None:
        parser.error("Execution requires the exact approved manifest digest and a new output directory.")
    out = args.output.resolve()
    if out.parent != Path(config["setup"]["private_root"]).resolve() or out.exists():
        parser.error("Use a new output directory in the pinned private root.")
    if any(not os.getenv(binding.key_env, "").strip() for binding in api.BINDINGS):
        parser.error("The three selected provider keys must be available.")

    os.umask(0o077)
    out.mkdir(mode=0o700)
    api.save_json(out / "manifest.json", {"manifest": plan, "sha256": digest})
    candidate = out / "candidate-driver"
    shutil.copyfile(driver, candidate)
    if api.digest(candidate.read_bytes()) != plan["driver_sha256"]:
        parser.error("The executable changed after manifest validation.")
    candidate.chmod(0o500)
    return execute_series(config, candidate, out, caps, digest, api.send)


def execute_series(config, driver, out, caps, digest, transport):
    summary = {"manifest_sha256": digest, "runs": []}
    for binding in api.BINDINGS:
        result = run_arm(config, driver, out, binding, caps[binding.model], transport)
        summary["runs"].append(result)
        api.save_json(out / "summary.json", summary)
        if result["stage_stop"]:
            break
    return 0 if len(summary["runs"]) == len(api.BINDINGS) and all(
        row["complete_delivery"] for row in summary["runs"]) else 1


if __name__ == "__main__":
    raise SystemExit(main())
