"""Prepare and check the Sol near-window probe without sending API requests."""

import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import time

import phase_a as api
import phase_b as stage
from shared import file_hash, read_json, write_json


SOL = next(binding for binding in api.BINDINGS if binding.model == "gpt-6.2-sol")
INPUT_CAP, TARGET_MIN, TARGET_MAX, _, _ = stage.WINDOWS[SOL.model]
COUNT_ENDPOINT = "https://api.openai.com/v1/responses/input_tokens"
COUNT_FIELDS = ("model", "input", "instructions", "reasoning", "text", "tools", "tool_choice",
                "parallel_tool_calls", "truncation")
GENERATION_OPTIONS = {
    "max_output_tokens": stage.OUTPUT_CAP,
    "stream": True,
    "store": False,
    "service_tier": "default",
    "prompt_cache_options": {"ttl": "30m"},
}


def dense_padding(rng, count):
    punctuation_pairs = (count * 88 // 100) // 2
    remainder = count - 2 * punctuation_pairs
    # Keep numeric and letter spans short while leaving enough room in the local
    # estimator for framing. The provider counter will measure the resulting input.
    return (
        "".join(rng.choice("0123456789") + rng.choice("+-*/|^&%=<>@:;")
                for _ in range(punctuation_pairs))
        + "".join(rng.choice("0123456789") + rng.choice("abcdefghijklmnopqrstuvwxyz")
                  for _ in range(remainder // 2))
        + "x" * (remainder % 2)
    )


def project_count(request):
    tools = request.get("tools", [])
    if (set(request) - set(COUNT_FIELDS) - set(GENERATION_OPTIONS)
            or request.get("model") != SOL.model
            or request.get("truncation") != "disabled"
            or request.get("tool_choice", "none") != "none"
            or not isinstance(tools, list)
            or any(not isinstance(tool, dict) or tool.get("type") != "function" for tool in tools)
            or not request.get("input")
            or any(request.get(key) != value for key, value in GENERATION_OPTIONS.items())
            or request.get("stream") is not True or request.get("store") is not False):
        raise ValueError("generation_request_outside_frozen_probe")
    return {key: request[key] for key in COUNT_FIELDS if key in request}


def reserve(body, native_input_estimate):
    if not api.counter(native_input_estimate):
        raise ValueError("invalid_native_input_estimate")
    inp = max(native_input_estimate, len(body) + api.FRAMING_ALLOWANCE)
    if inp < TARGET_MIN:
        raise ValueError("local_input_reservation_below_target")
    if inp > INPUT_CAP:
        raise ValueError("local_input_reservation_exceeds_cap")
    usage = api.Usage(inp, stage.OUTPUT_CAP, None, None)
    rates, _ = api.tariff_for(SOL, None, None, usage)
    cost, _ = usage.cost(rates)
    return {"input_tokens": inp, "output_tokens": stage.OUTPUT_CAP, "usd": str(cost)}


def manifest_digest(plan):
    return api.digest(json.dumps(plan, sort_keys=True, separators=(",", ":"),
                                allow_nan=False).encode())


class LocalCapture(stage.Trial):
    packet = None

    def exchange(self, case, step, packet, events):
        self.packet = packet
        return {"turn": {"action": "finish", "message": json.dumps(case.expected)},
                "usage": {"input_tokens": packet["estimated_input"], "output_tokens": 90}}


def prepare(driver, output):
    driver = driver.resolve(strict=True)
    driver_hash = file_hash(driver)
    output.mkdir(mode=0o700)
    fixture = stage.long_case(output / "fixture", SOL.model, 890_000,
                              "sol-near-window-v1", "B2", pad=dense_padding)
    trial = LocalCapture(SOL, None, output, driver, time.monotonic() + 120, transport=None)
    status, events, report = trial.drive(fixture, ("B2",))
    if (status or not trial.packet or not report or report["outcome"] != "completed"
            or file_hash(driver) != driver_hash):
        raise ValueError("native_offline_capture_did_not_complete")
    request = json.loads(trial.packet["request"])
    request.update(service_tier="default", reasoning={"effort": "low"},
                   truncation="disabled", prompt_cache_options={"ttl": "30m"})
    count_body = api.wire(project_count(request))
    body = api.wire(request)
    reservation = reserve(body, trial.packet["estimated_input"])
    starts = [event for event in events if event["kind"] == "model_started"]
    if len(starts) != 1 or starts[0]["token_reservation"]["input"]["tokens"] != trial.packet["estimated_input"]:
        raise ValueError("unexpected_model_request_count")
    (output / "generation.json").write_bytes(body)
    (output / "count-request.json").write_bytes(count_body)
    plan = {
        "schema": 1, "purpose": "sol_near_window_synthetic_probe", "model": SOL.model,
        "generation_endpoint": f"https://{SOL.host}{SOL.path}", "count_endpoint": COUNT_ENDPOINT,
        "driver_sha256": driver_hash,
        "generation_sha256": api.digest(body), "count_request_sha256": api.digest(count_body),
        "request_bytes": len(body), "native_input_estimate": trial.packet["estimated_input"],
        "marker_wire_fractions": stage.locations(body, fixture.anchors),
        "expected_answer": fixture.expected,
        "target_input_tokens": [TARGET_MIN, TARGET_MAX],
        "sendable_count_range": [TARGET_MIN, min(TARGET_MAX, reservation["input_tokens"])],
        "generation_reservation": reservation,
        "model_service_requests": 0, "count_service_requests": 0,
    }
    digest = manifest_digest(plan)
    write_json(output / "manifest.json", {"plan": plan, "sha256": digest})
    return digest


@dataclass(frozen=True)
class ProbeBundle:
    plan: dict
    generation_body: bytes
    count_body: bytes


def load_bundle(bundle, expected_digest):
    sealed = read_json(bundle / "manifest.json")
    plan = sealed["plan"]
    if expected_digest != sealed["sha256"] or manifest_digest(plan) != expected_digest:
        raise ValueError("probe_bundle_digest_mismatch")
    body = (bundle / "generation.json").read_bytes()
    count_body = (bundle / "count-request.json").read_bytes()
    reservation = reserve(body, plan["native_input_estimate"])
    if (api.digest(body) != plan["generation_sha256"]
            or api.digest(count_body) != plan["count_request_sha256"]
            or api.wire(project_count(json.loads(body))) != count_body
            or reservation != plan["generation_reservation"]):
        raise ValueError("probe_request_changed")
    return ProbeBundle(plan, body, count_body)


def validate_count(plan, receipt):
    if not isinstance(receipt, dict) or receipt.get("request_sha256") != plan["count_request_sha256"]:
        raise ValueError("count_receipt_is_for_different_input")
    response = receipt.get("response")
    if (receipt.get("http_status") != 200 or not isinstance(response, dict)
            or response.get("object") != "response.input_tokens"):
        raise ValueError("invalid_count_receipt")
    count = api.counter(response.get("input_tokens"))
    reservation = plan["generation_reservation"]
    if count is None or not TARGET_MIN <= count <= min(TARGET_MAX, reservation["input_tokens"]):
        raise ValueError("count_outside_metered_near_window_target")
    return {"input_tokens": count, "generation_reservation": reservation,
            "generation_sha256": plan["generation_sha256"]}


def check_count(bundle, expected_digest, receipt):
    return validate_count(load_bundle(bundle, expected_digest).plan, receipt)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    capture = commands.add_parser("prepare")
    capture.add_argument("--driver", type=Path, required=True)
    capture.add_argument("--output", type=Path, required=True)
    check = commands.add_parser("check-count")
    check.add_argument("--bundle", type=Path, required=True)
    check.add_argument("--sha256", required=True)
    check.add_argument("--receipt", type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    if args.command == "prepare":
        print(prepare(args.driver, args.output))
    else:
        print(json.dumps(check_count(args.bundle, args.sha256, read_json(args.receipt))))


if __name__ == "__main__":
    main()
