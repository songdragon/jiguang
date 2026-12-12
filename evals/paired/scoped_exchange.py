"""Meter native replies before applying the current paired run's tool policy."""

from datetime import datetime, timezone
import json
import time

import metered_c2
import phase_a as api
import phase_c as phase
from replay_stage_c import decode


class ScopedGate(metered_c2.Gate):
    def normalize(self, request):
        return metered_c2.standard_request(self.binding, request, allow_flash_focus=True)


def start_attempt(arm, packet):
    remaining = min(240, arm.deadline - time.monotonic())
    if remaining <= 0:
        raise phase.ArmLimit("wallclock_cap")
    body, (inp, out, fee) = arm.gate.reserve(json.loads(packet["request"]), packet["estimated_input"])
    count = arm.gate.attempts
    row = {"attempt": count, "input_estimated": packet["estimated_input"],
           "request_bytes": len(body), "request_sha256": api.digest(body),
           "submitted_at": api.iso(datetime.now(timezone.utc)), "reserved_input": inp,
           "reserved_output": out, f"reserved_{arm.binding.currency.lower()}": str(fee)}
    (arm.root / f"request-{count:02d}.json").write_bytes(body)
    api.append_json(arm.root / "provider-journal.jsonl", dict(row, kind="attempt_started"))
    return body, row, remaining


def settle_reply(arm, receipt, row):
    usage = phase.terminal_usage(arm.binding, receipt)
    if usage is not None:
        row.update(input_tokens=usage.input, output_tokens=usage.output,
                   cache_read_tokens=usage.read, cache_write_tokens=usage.write)
        arm.resolved_model = phase.resolved_model(arm.binding, receipt.model, arm.resolved_model)
    amount, source, exceeds = arm.gate.settle(usage)
    row.update({f"fee_{arm.binding.currency.lower()}": str(amount), "fee_source": source})
    if exceeds:
        raise api.StopStage("reported_usage_exceeded_reservation")
    return usage


def native_payload(arm, response_path, usage, row):
    protocol = "responses" if arm.binding.responses else "messages"
    wire_key = "sse" if arm.binding.responses else "messages_sse"
    measured = {"input_tokens": usage.input, "output_tokens": usage.output}
    cache = {"read_tokens": usage.read, "written_tokens": usage.write}
    sse, error = None, None
    try:
        data = response_path.read_bytes()
        actual = decode(arm.binding, data)
        if (phase.terminal_usage(arm.binding, actual) != usage
                or phase.resolved_model(arm.binding, actual.model, arm.resolved_model) != arm.resolved_model):
            raise api.StopStage("native_receipt_mismatch")
        arm.check_scope(actual)
        sse = data.decode("utf-8")
        row["result"] = f"forwarded_to_{protocol}_decoder"
    except phase.ScopeDenied as exc:
        arm.stop = str(exc)
        row["result"] = arm.stop
        error = {"kind": "permanent", "message": arm.stop, "usage": measured}
    except ValueError as exc:
        row["result"] = api.checked_label(str(exc)) or type(exc).__name__
        error = {"kind": "invalid_output", "message": row["result"], "usage": measured}
    return {wire_key: sse, "error": error, "usage": measured, "cache_usage": cache}


def exchange(arm, packet):
    body, row, remaining = start_attempt(arm, packet)
    count = row["attempt"]
    response_path = arm.root / f"response-{count:02d}.sse"
    arm.receipts.append(row)
    try:
        receipt, http_status, elapsed = arm.transport(arm.binding, body, response_path, remaining)
        row.update(http_status=http_status, elapsed_seconds=elapsed, model=receipt.model,
                   terminal=receipt.terminal, transport_error=receipt.error, stop_reason=receipt.stop,
                   request_id=receipt.request_id, response_id=receipt.response_id)
        usage = settle_reply(arm, receipt, row)
        return native_payload(arm, response_path, usage, row)
    except api.StopStage as exc:
        row["result"] = arm.stop = str(exc)
        raise
    except OSError:
        row["result"] = arm.stop = "transport_or_response_io_error"
        raise
    finally:
        api.append_json(arm.root / "provider-journal.jsonl", dict(row, kind="attempt_finished"))
        print(f"{arm.case_id} {arm.name} request={count} {row.get('result', 'unclassified_error')} "
              f"{row.get('input_tokens')}+{row.get('output_tokens')}", flush=True)
