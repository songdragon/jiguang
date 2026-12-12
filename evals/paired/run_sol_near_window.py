"""Run the two separately authorized requests for one sealed Sol probe."""

import argparse
from datetime import datetime, timezone
from decimal import Decimal, InvalidOperation
import http.client
import json
import os
from pathlib import Path
import signal
from urllib.parse import urlsplit

import phase_a as api
import phase_b as stage
from phase_c import resolved_model, terminal_usage
from shared import file_hash, read_json
import sol_near_window as probe


STATE_ROOT = stage.PRIVATE / "sol-near-window"
COUNT_TIMEOUT = 90
GENERATION_TIMEOUT = 600
MAX_COUNT_RESPONSE = 65_536


def sync_directory(path):
    descriptor = os.open(path, os.O_RDONLY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def publish(attempt, name, record):
    pending = attempt / f"{name}.tmp"
    api.append_json(pending, record)
    pending.replace(attempt / f"{name}.json")
    sync_directory(attempt)


def claim(root, probe_digest, plan, phase):
    state = root / plan["generation_sha256"]
    state.mkdir(mode=0o700, parents=True, exist_ok=True)
    sync_directory(root)
    sync_directory(root.parent)
    attempt = state / phase
    try:
        attempt.mkdir(mode=0o700)
    except FileExistsError:
        raise ValueError(f"{phase}_already_claimed") from None
    publish(attempt, "intent", {
        "bundle_sha256": probe_digest, "phase": phase,
        "request_sha256": plan["count_request_sha256" if phase == "count" else "generation_sha256"],
        "generation_reservation": plan["generation_reservation"] if phase == "generation" else None,
        "started_at": api.iso(datetime.now(timezone.utc)),
    })
    sync_directory(state)
    return attempt


def send_count(body, timeout):
    endpoint = urlsplit(probe.COUNT_ENDPOINT)
    headers = {"Authorization": "Bearer " + os.environ[probe.SOL.key_env],
               "Content-Type": "application/json", "Accept": "application/json"}
    connection = http.client.HTTPSConnection(endpoint.hostname, timeout=timeout)

    def alarm(*_):
        raise TimeoutError("count_request_deadline")

    previous = signal.signal(signal.SIGALRM, alarm)
    signal.setitimer(signal.ITIMER_REAL, timeout)
    try:
        connection.request("POST", endpoint.path, body, headers)
        response = connection.getresponse()
        raw = response.read(MAX_COUNT_RESPONSE + 1)
        value = None
        if response.status == 200 and len(raw) <= MAX_COUNT_RESPONSE:
            try:
                value = json.loads(raw)
            except ValueError:
                pass
        return {"http_status": response.status, "response": value,
                "request_id": api.checked_label(response.getheader("x-request-id"))}
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)
        connection.close()


def run_count(bundle, digest, root, transport=send_count):
    loaded = probe.load_bundle(bundle, digest)
    plan = loaded.plan
    attempt = claim(root, digest, plan, "count")
    result = {"bundle_sha256": digest, "request_sha256": plan["count_request_sha256"]}
    try:
        returned = transport(loaded.count_body, COUNT_TIMEOUT)
    except (OSError, http.client.HTTPException, ValueError) as error:
        result.update(outcome="stopped", reason=type(error).__name__)
    else:
        result.update(http_status=returned["http_status"], response=returned["response"],
                      request_id=returned.get("request_id"))
        try:
            checked = probe.validate_count(plan, result)
            result.update(outcome="eligible", input_tokens=checked["input_tokens"])
        except ValueError as error:
            result.update(outcome="stopped", reason=str(error))
    publish(attempt, "result", result)
    return result


def settle(plan, counted_input, reply, status):
    reservation = plan["generation_reservation"]
    result = {"outcome": "stopped", "http_status": status,
              "request_id": reply.request_id, "response_id": reply.response_id,
              "held_usd": reservation["usd"]}
    usage = terminal_usage(probe.SOL, reply)
    if usage is None:
        return dict(result, reason="missing_total_usage")
    result.update(input_tokens=usage.input, output_tokens=usage.output,
                  cache_read_tokens=usage.read, cache_write_tokens=usage.write)
    try:
        model = resolved_model(probe.SOL, reply.model)
    except api.StopStage as error:
        return dict(result, reason=str(error))
    rates, pricing = api.tariff_for(probe.SOL, None, None, usage)
    actual, source = usage.cost(rates)
    result.update(settled_usd=str(actual), held_usd=None, model=model, tariff=pricing, cost_source=source)
    if (usage.input > reservation["input_tokens"] or usage.output > reservation["output_tokens"]
            or actual > Decimal(reservation["usd"])):
        return dict(result, reason="reported_usage_exceeded_reservation")
    if status != 200:
        return dict(result, reason="generation_http_failed")
    if usage.input != counted_input:
        return dict(result, reason="count_and_generation_input_differ")
    if (not isinstance(reply.output, list)
            or any(not isinstance(item, dict) or item.get("type") not in ("message", "reasoning")
                   for item in reply.output)):
        return dict(result, reason="unexpected_tool_in_window_probe")
    try:
        stage.choose_turn(probe.SOL, reply, "B2", plan["expected_answer"])
    except stage.Rejected as error:
        return dict(result, reason=str(error))
    return dict(result, outcome="passed")


def run_generation(bundle, digest, root, max_usd, transport=api.send):
    loaded = probe.load_bundle(bundle, digest)
    plan = loaded.plan
    reservation = plan["generation_reservation"]
    if not max_usd.is_finite() or Decimal(reservation["usd"]) > max_usd:
        raise ValueError("approved_fee_below_reservation")
    count_file = root / plan["generation_sha256"] / "count" / "result.json"
    if not count_file.is_file():
        raise ValueError("eligible_count_receipt_required")
    count = read_json(count_file)
    if count.get("outcome") != "eligible" or count.get("bundle_sha256") != digest:
        raise ValueError("eligible_count_receipt_required")
    checked = probe.validate_count(plan, count)
    attempt = claim(root, digest, plan, "generation")
    response_path = attempt / "response.sse"
    reply, status, elapsed = transport(probe.SOL, loaded.generation_body, response_path, GENERATION_TIMEOUT)
    result = settle(plan, checked["input_tokens"], reply, status)
    if response_path.is_file():
        with response_path.open("rb") as raw:
            os.fsync(raw.fileno())
        result["response_sha256"] = file_hash(response_path)
    result.update(bundle_sha256=digest, request_sha256=plan["generation_sha256"],
                  counted_input_tokens=checked["input_tokens"], elapsed_seconds=elapsed)
    publish(attempt, "result", result)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="phase", required=True)
    for phase in ("count", "generate"):
        command = commands.add_parser(phase)
        command.add_argument("--bundle", type=Path, required=True)
        command.add_argument("--approved-digest", required=True)
        if phase == "generate":
            command.add_argument("--max-usd", required=True)
    args = parser.parse_args()
    if not os.environ.get(probe.SOL.key_env):
        parser.error(f"{probe.SOL.key_env} is required for the official endpoint")
    os.umask(0o077)
    try:
        if args.phase == "count":
            result = run_count(args.bundle, args.approved_digest, STATE_ROOT)
        else:
            result = run_generation(args.bundle, args.approved_digest, STATE_ROOT, Decimal(args.max_usd))
    except InvalidOperation:
        parser.error("--max-usd must be a finite decimal amount")
    except (ValueError, OSError) as error:
        parser.exit(2, f"{error}\n")
    print(json.dumps(result))
    return int(result["outcome"] == "stopped")


if __name__ == "__main__":
    raise SystemExit(main())
