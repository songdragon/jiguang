"""Preflight and submit one sealed synthetic near-window Flash request."""

import argparse
from decimal import Decimal
import json
import os
from pathlib import Path
import secrets
import subprocess
import time

import audit_proxy_shadow as audit
import phase_a as api
import phase_b as stage
from phase_c import resolved_model, terminal_usage
from replay_stage_c import reply_for_sse
from shadow_meter import DENSE_ASCII, Reservation, RustRequestMeter, compare
from shared import file_hash, read_json, write_json


FLASH = next(binding for binding in api.BINDINGS if binding.model == "deepseek-flash")
STEP = "B2"
MAX_USD = Decimal("5")
CORPUS_BYTES = 980_000
RUNNER_FILES = (
    "run_flash_near_window.py", "phase_a.py", "phase_b.py", "phase_c.py", "shadow_meter.py",
    "audit_proxy_shadow.py", "audit_shadow_holdouts.py", "replay_stage_c.py", "shared.py",
)


class SingleNearGate(stage.Gate):
    def _check_order(self, step, _order):
        # The user approved one B2 after offline preflight in place of an earlier paid B1.
        if self.binding != FLASH or step != STEP or self.attempted:
            raise api.StopStage("unplanned_or_duplicate_attempt")


def record_claim(path, reading, legacy):
    with path.open("x", encoding="utf-8") as stream:
        stream.write(json.dumps({"model": FLASH.model, "request_sha256": reading["request_sha256"],
                                 "reservation": legacy.as_record()}) + "\n")
        stream.flush()
        os.fsync(stream.fileno())
    directory = os.open(path.parent, os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def fake_factory(answer):
    def send(binding, _body, dest, _remaining):
        frames = [
            {"type": "message_start", "message": {"role": "assistant", "model": FLASH.model,
                                                 "usage": {"input_tokens": 955_000,
                                                           "cache_read_input_tokens": 0}}},
            {"type": "content_block_start", "index": 0,
             "content_block": {"type": "text", "text": json.dumps(answer, sort_keys=True)}},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": {"stop_reason": "end_turn"},
             "usage": {"output_tokens": 24}},
            {"type": "message_stop"},
        ]
        return reply_for_sse(binding, dest, b"".join(b"data: " + api.wire(frame) + b"\n\n" for frame in frames))
    return send


def check_terminal_reply(binding, reply, status):
    # A start-frame usage estimate cannot release the old gate's reservation.
    if status != 200 or terminal_usage(binding, reply) is None:
        reply.raw_usage = {}
        return
    try:
        resolved_model(binding, reply.model)
    except api.StopStage as error:
        reply.error = str(error)
        reply.raw_usage = {}


def dispatch(gate, meter, frozen_sha, claim, transport, result):
    def send(binding, body, dest, remaining):
        if binding != FLASH or gate.attempted != [STEP] or gate.pending is None:
            raise api.StopStage("unapproved_transport")
        legacy = Reservation(*gate.pending)
        reading = meter.measure(binding, body, frozen_sha or api.digest(body))
        shadow = compare(binding, reading, legacy, audit.phase_b_reservation_rates)
        result["shadow_preflight"] = shadow
        cap = gate.limits[stage.STEPS.index(STEP)]
        if (reading["request_shape"] != DENSE_ASCII or shadow["shadow_margin_bps"] != 625
                or not shadow["shadow"]["input_tokens"] <= cap < shadow["baseline_shadow"]["input_tokens"]):
            raise api.StopStage("preflight_shape_or_window_mismatch")
        if legacy.fee > MAX_USD:
            raise api.StopStage("approved_currency_cap")
        if claim is not None:
            record_claim(claim, reading, legacy)
        reply, status, elapsed = transport(binding, body, dest, remaining)
        result["provider"] = {"http_status": status, "request_id": reply.request_id,
                              "model": reply.model, "stop": reply.stop, "terminal": reply.terminal,
                              "error": reply.error, "elapsed_seconds": elapsed}
        check_terminal_reply(binding, reply, status)
        return reply, status, elapsed
    return send


def execute_case(folder, driver, meter, seed, *, frozen_sha=None, live=False):
    folder.mkdir(mode=0o700)
    case = stage.long_case(folder / "case", FLASH.model, CORPUS_BYTES, seed, STEP)
    gate = SingleNearGate(FLASH, dict.fromkeys(stage.CURRENCY_CAP, Decimal(0)))
    claim = folder / "live-claim.json" if live else None
    sender = api.send if live else fake_factory(case.expected)
    result = {"mode": "live" if live else "preflight", "outcome": "stopped"}
    trial = stage.Trial(FLASH, gate, folder, driver, time.monotonic() + 620,
                        dispatch(gate, meter, frozen_sha, claim, sender, result))
    try:
        code, _, report = trial.drive(case, (STEP,))
        if code or not report or report["outcome"] != "completed":
            raise stage.Rejected(trial.rows[0]["result"] if trial.rows else "driver_did_not_complete")
        fresh_gate = SingleNearGate(FLASH, dict.fromkeys(stage.CURRENCY_CAP, Decimal(0)))
        journal = audit.read_journal(folder / "journal.jsonl")
        checked = audit.audit_attempt(meter, folder, fresh_gate, journal, trial.rows[0])
        result["audit"] = checked
        observed = checked["observed"]
        if any(Decimal(observed[key]) for key in ("input_overrun", "output_overrun", "fee_overrun")):
            raise stage.Rejected("calibrated_reservation_exceeded")
        result["outcome"] = "passed"
    except (api.StopStage, stage.Rejected, ValueError, OSError, subprocess.SubprocessError) as error:
        result["reason"] = str(error)
    finally:
        result.update(provider_attempts=int(claim is not None and claim.exists()),
                      proxy_attempts=len(gate.attempted), rows=trial.rows,
                      held_usd=str(gate.pending[2]) if gate.pending else None,
                      settled_usd=str(gate.spent) if gate.attempted and gate.pending is None else None)
        write_json(folder / "result.json", result)
    return result


def check_offline_guards(meter, body, estimate):
    gate = SingleNearGate(FLASH, dict.fromkeys(stage.CURRENCY_CAP, Decimal(0)))
    request = json.loads(body)
    try:
        gate.admit(STEP, request, gate.limits[1] + 1)
    except api.StopStage as error:
        if str(error) != "per_request_token_cap" or gate.pending is not None or gate.attempted:
            raise
    else:
        raise ValueError("offline_gate_accepted_over_budget_request")
    final_body, held = gate.admit(STEP, request, estimate)
    if final_body != body:
        raise ValueError("offline_gate_changed_final_body")
    provisional = api.Reply(
        raw_usage={"input_tokens": 950_000, "output_tokens": 1, "cache_read_input_tokens": 0},
        model=FLASH.model,
    )
    check_terminal_reply(FLASH, provisional, 200)
    if provisional.raw_usage:
        raise ValueError("offline_gate_accepted_provisional_usage")
    check_guard(lambda: gate.settle(None, None, None), "missing_total_usage")
    check_guard(lambda: gate.admit(STEP, request, estimate), "unknown_usage_reservation_held")
    if held != gate.pending or gate.attempted != [STEP]:
        raise ValueError("offline_gate_released_unsettled_reservation")
    check_guard(lambda: meter.measure(FLASH, body + b" ", api.digest(body)),
                "final_request_digest_mismatch")


def check_guard(run, expected):
    try:
        run()
    except (api.StopStage, ValueError) as error:
        if str(error) == expected:
            return
        raise
    raise ValueError(f"offline_gate_did_not_raise_{expected}")


def source_hashes():
    folder = Path(__file__).resolve().parent
    return {name: file_hash(folder / name) for name in RUNNER_FILES}


def preflight(root, driver, meter):
    root.mkdir(mode=0o700)
    seed = secrets.token_hex(16)
    inputs = {"driver_sha256": file_hash(driver), "meter_sha256": meter.sha256,
              "runner_sha256": source_hashes()}
    dry = root / "offline"
    result = execute_case(dry, driver, meter, seed)
    if result["outcome"] != "passed" or result["provider_attempts"] or result["proxy_attempts"] != 1:
        raise ValueError("offline_rehearsal_failed")
    row, = result["rows"]
    check_offline_guards(meter, (dry / "B2.request.json").read_bytes(), row["estimated_input"])
    plan = {"schema": 1, "model": FLASH.model, "seed": seed, "maximum_usd": str(MAX_USD),
            "request_sha256": row["request_sha256"], "offline_result_sha256": file_hash(dry / "result.json"),
            **inputs}
    write_json(root / "plan.json", plan)
    return result


def execute(root, driver, meter, approved_digest):
    plan_file = root / "plan.json"
    if file_hash(plan_file) != approved_digest:
        raise ValueError("preflight_plan_changed")
    plan = read_json(plan_file)
    expected = {"schema": 1, "model": FLASH.model, "maximum_usd": str(MAX_USD),
                "driver_sha256": file_hash(driver), "meter_sha256": meter.sha256,
                "runner_sha256": source_hashes(),
                "offline_result_sha256": file_hash(root / "offline" / "result.json"),
                "request_sha256": file_hash(root / "offline" / "B2.request.json")}
    if any(plan.get(key) != value for key, value in expected.items()):
        raise ValueError("preflight_input_changed")
    if read_json(root / "offline" / "result.json")["outcome"] != "passed":
        raise ValueError("offline_rehearsal_failed")
    if not os.environ.get(FLASH.key_env):
        raise ValueError("missing_deepseek_credential")
    return execute_case(root / "live", driver, meter, plan["seed"], frozen_sha=plan["request_sha256"], live=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("preflight", "execute"))
    for name in ("output", "driver", "meter"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--meter-sha256", required=True)
    parser.add_argument("--approved-digest")
    args = parser.parse_args()
    os.umask(0o077)
    meter = RustRequestMeter(args.meter, args.meter_sha256)
    root, driver = args.output.resolve(), args.driver.resolve(strict=True)
    if args.mode == "preflight":
        result = preflight(root, driver, meter)
    else:
        if not args.approved_digest:
            parser.error("execute requires the approved preflight digest")
        result = execute(root, driver, meter, args.approved_digest)
    print(json.dumps({key: result[key] for key in ("mode", "outcome", "provider_attempts")}))
    return int(result["outcome"] != "passed")


if __name__ == "__main__":
    raise SystemExit(main())
