"""Run only the four approved JG-0226 cache probes per official endpoint."""
from dataclasses import dataclass, field
from datetime import datetime, timezone
from decimal import Decimal as D
import argparse
import copy
import hashlib
import http.client
import json
import os
from pathlib import Path
import random
import re
import signal
import subprocess
import time

STEPS = ("A1", "A2", "A3", "A4")
MAX_INPUT = 75_000
MAX_OUTPUT = 2_000
MAX_SECONDS = 180
MODEL_SECONDS = 720
FRAMING_ALLOWANCE = 4_096
AUTHORIZED_CAPS = {"USD": D("1.15"), "CNY": D("3")}
FROZEN_COMMIT = "799bb672fdadaabd7641c0d71b1a8304289ca9a3"
GRAMMAR = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.:/-]{0,120}")


@dataclass(frozen=True)
class Binding:
    model: str
    host: str
    path: str
    key_env: str
    currency: str
    cap: D
    # Uncached input, cached read, cache creation, output per million tokens.
    tariff: tuple

    @property
    def responses(self):
        return self.host == "api.openai.com"


BINDINGS = (
    Binding("gpt-6.2-sol", "api.openai.com", "/v1/responses", "OPENAI_API_KEY",
            "USD", D("1"), tuple(map(D, ("2", ".10", "2.50", "10")))),
    Binding("deepseek-flash", "api.deepseek.com", "/anthropic/v1/messages", "DEEPSEEK_API_KEY",
            "USD", D(".15"), tuple(map(D, (".30", ".006", ".30", "1.20")))),
    Binding("glm-5.4", "open.bigmodel.cn", "/api/anthropic/v1/messages", "GLM_API_KEY",
            "CNY", D("3"), tuple(map(D, ("8", "2", "8", "28")))),
)


class StopStage(Exception):
    pass


class ProtocolStop(Exception):
    pass


def wire(value):
    return json.dumps(value, separators=(",", ":"), ensure_ascii=True, allow_nan=False).encode()


def digest(value):
    return hashlib.sha256(value).hexdigest()


def iso(instant):
    return instant.isoformat(timespec="milliseconds")


def checked_label(value):
    return value if isinstance(value, str) and GRAMMAR.fullmatch(value) else None


def counter(value):
    return value if type(value) is int and value >= 0 else None


@dataclass(frozen=True)
class Usage:
    input: int
    output: int
    read: int | None
    write: int | None

    def cost(self, tariff):
        ordinary, cached, creation, output = tariff
        if self.read is None or self.write is None:
            # Unknown categories are reserved at the most expensive input rate.
            read = self.read or 0
            write = self.write or 0
            other = max(ordinary, cached, creation)
            amount = (self.input - read - write) * other + read * cached + write * creation
            return (amount + self.output * output) / 1_000_000, "tariff_upper_bound"
        amount = (self.input - self.read - self.write) * ordinary
        amount += self.read * cached + self.write * creation + self.output * output
        return amount / 1_000_000, "tariff_calculated"


def usage_from(binding, raw):
    inp = counter(raw.get("input_tokens"))
    out = counter(raw.get("output_tokens"))
    if inp is None or out is None:
        return None
    if binding.responses:
        details = raw.get("input_tokens_details") or {}
        if not isinstance(details, dict):
            return None
        read = counter(details.get("cached_tokens"))
        write = counter(details.get("cache_write_tokens"))
        if (read or 0) + (write or 0) > inp:
            return None
    else:
        read = counter(raw.get("cache_read_input_tokens"))
        write = counter(raw.get("cache_creation_input_tokens"))
        if binding.model == "deepseek-flash":
            if read is None:
                return None
            # Published DeepSeek Messages contract currently has zero creation tokens.
            write = write if write is not None else 0
        additive = inp + (read or 0) + (write or 0)
        reported_total = counter(raw.get("total_tokens"))
        if binding.model == "glm-5.4" and reported_total == inp + out:
            # Some compatible gateways may return an explicit inclusive total.
            if (read or 0) + (write or 0) > inp:
                return None
        else:
            inp = additive
    total = counter(raw.get("total_tokens"))
    if total is not None and total != inp + out:
        return None
    return Usage(inp, out, read, write)


def tariff_for(binding, started, ended, usage):
    if binding.responses and usage.input > 272_000:
        a, b, c, d = binding.tariff
        return (2*a, 2*b, 2*c, D("1.5")*d), "openai_long_input"
    if binding.model == "deepseek-flash":
        # During the two UTC weekday peak bands reserve and report the peak tariff.
        # Weekends and all times outside the peak bands are documented off-peak.
        def weekend_or_outside_band(t):
            return t.weekday() >= 5 or not (1 <= t.hour < 4 or 6 <= t.hour < 10)
        if weekend_or_outside_band(started) and weekend_or_outside_band(ended):
            return tuple(rate / 2 for rate in binding.tariff), "deepseek_off_peak"
        return binding.tariff, "deepseek_peak_or_boundary"
    return binding.tariff, "public_token_tariff"


@dataclass
class Gate:
    binding: Binding
    pool: dict
    attempts: int = 0
    input: int = 0
    output: int = 0
    cost: D = D(0)
    pending: tuple | None = None

    def admit(self, step, request, estimated_input):
        if self.pending is not None:
            raise StopStage("unknown_usage_reservation_held")
        if self.attempts >= len(STEPS) or step != STEPS[self.attempts]:
            raise StopStage("unplanned_or_duplicate_attempt")
        # The fixture is printable ASCII. Use the entire encoded body as a
        # conservative content bound, plus room for provider-side rendering.
        inp = max(len(wire(request)) + FRAMING_ALLOWANCE, estimated_input)
        limit_field = "max_output_tokens" if self.binding.responses else "max_tokens"
        out = counter(request.get(limit_field))
        if request.get("model") != self.binding.model or not request.get("stream"):
            raise StopStage("binding_or_stream_configuration_changed")
        if inp > MAX_INPUT or out is None or not 1 <= out <= MAX_OUTPUT:
            raise StopStage("per_request_token_cap")
        if self.input + inp > len(STEPS) * MAX_INPUT or self.output + out > len(STEPS) * MAX_OUTPUT:
            raise StopStage("model_token_cap")
        max_rate = max(self.binding.tariff[:3])
        reserve = (inp * max_rate + out * self.binding.tariff[3]) / 1_000_000
        currency = self.binding.currency
        if self.cost + reserve > self.binding.cap or self.pool[currency] + reserve > AUTHORIZED_CAPS[currency]:
            raise StopStage("currency_cap")
        self.pending = inp, out, reserve
        self.attempts += 1
        self.pool[currency] += reserve
        return inp, out, reserve

    def settle(self, usage, rate):
        if usage is None:
            raise StopStage("missing_total_usage")
        inp, out, held = self.pending
        amount, source = usage.cost(rate)
        self.pending = None
        self.pool[self.binding.currency] += amount - held
        self.input += usage.input
        self.output += usage.output
        self.cost += amount
        stop = None
        if usage.input > inp or usage.output > out or amount > held:
            stop = "reported_usage_exceeded_reservation"
        if (self.cost > self.binding.cap
                or self.pool[self.binding.currency] > AUTHORIZED_CAPS[self.binding.currency]):
            stop = "reported_cost_exceeded_cap"
        return amount, source, stop


@dataclass
class Reply:
    raw_usage: dict = field(default_factory=dict)
    output: list = field(default_factory=list)
    model: str | None = None
    request_id: str | None = None
    response_id: str | None = None
    stop: str | None = None
    terminal: bool = False
    error: str | None = None
    effective_reasoning: str | None = None
    first_token_seconds: float | None = None


class Decode:
    def __init__(self, binding):
        self.binding = binding
        self.reply = Reply()
        self.blocks = {}
        self.partial = {}
        self.final_output_usage = False

    def event(self, event, elapsed):
        kind = event.get("type", "")
        if self.reply.first_token_seconds is None and (
            kind in ("response.output_text.delta", "response.reasoning_summary_text.delta",
                     "response.function_call_arguments.delta", "content_block_delta")
        ):
            self.reply.first_token_seconds = round(elapsed, 4)
        if self.binding.responses:
            self.responses_event(kind, event)
        else:
            self.messages_event(kind, event)

    def responses_event(self, kind, event):
        reply = self.reply
        if kind in ("response.completed", "response.incomplete", "response.failed"):
            response = event.get("response") or {}
            reply.raw_usage = response.get("usage") or {}
            reply.model = checked_label(response.get("model"))
            reply.response_id = checked_label(response.get("id"))
            reply.output = response.get("output") or []
            reply.effective_reasoning = checked_label((response.get("reasoning") or {}).get("effort"))
            reply.stop = checked_label(response.get("status"))
            reply.terminal = True
            if kind != "response.completed" or reply.stop != "completed":
                reply.error = checked_label((response.get("error") or {}).get("code")) or kind
        elif kind == "error":
            reply.error = checked_label(event.get("code")) or "responses_error_event"
            reply.terminal = True

    def messages_event(self, kind, event):
        reply = self.reply
        if kind == "message_start":
            message = event.get("message") or {}
            reply.model = checked_label(message.get("model"))
            reply.response_id = checked_label(message.get("id"))
            reply.raw_usage.update(message.get("usage") or {})
        elif kind == "content_block_start":
            self.blocks[event["index"]] = event["content_block"].copy()
        elif kind == "content_block_delta":
            idx, delta = event["index"], event["delta"]
            block = self.blocks[idx]
            target = {"text_delta": "text", "thinking_delta": "thinking",
                      "signature_delta": "signature"}.get(delta["type"])
            if target:
                block[target] = block.get(target, "") + delta.get(target, "")
            elif delta["type"] == "input_json_delta":
                self.partial[idx] = self.partial.get(idx, "") + delta["partial_json"]
        elif kind == "content_block_stop" and event["index"] in self.partial:
            idx = event["index"]
            try:
                self.blocks[idx]["input"] = json.loads(self.partial.pop(idx))
            except json.JSONDecodeError:
                # Keep reading the terminal usage even when tool parameters are malformed.
                self.blocks[idx]["input"] = None
        elif kind == "message_delta":
            acquired = event.get("usage") or {}
            # Start/delta are cumulative component reports, not separate charges.
            reply.raw_usage.update({key: value for key, value in acquired.items() if value is not None})
            self.final_output_usage |= counter(acquired.get("output_tokens")) is not None
            reply.stop = checked_label((event.get("delta") or {}).get("stop_reason")) or reply.stop
        elif kind == "message_stop":
            reply.output = [self.blocks[key] for key in sorted(self.blocks)]
            reply.terminal = True
            if not self.final_output_usage:
                reply.raw_usage.pop("output_tokens", None)
        elif kind == "error":
            reply.error = checked_label((event.get("error") or {}).get("type")) or "messages_error_event"
            reply.terminal = True
            if not self.final_output_usage:
                reply.raw_usage.pop("output_tokens", None)


def read_events(response, raw, decoder, start):
    data = []
    while not decoder.reply.terminal:
        line = response.readline(1_048_577)
        if not line:
            break
        raw.write(line)
        if len(line) > 1_048_576:
            raise ValueError("sse_frame_too_large")
        stripped = line.rstrip(b"\r\n")
        if stripped.startswith(b"data:"):
            data.append(stripped[5:].lstrip())
        elif not stripped and data:
            combined = b"\n".join(data)
            data.clear()
            if combined != b"[DONE]":
                decoder.event(json.loads(combined), time.monotonic() - start)


def send(binding, payload, raw_path, timeout):
    decoder = Decode(binding)
    start = time.monotonic()
    old_handler = signal.getsignal(signal.SIGALRM)

    def alarm(*_):
        raise TimeoutError("request_deadline")

    connection = http.client.HTTPSConnection(binding.host, timeout=timeout)
    headers = {"Content-Type": "application/json", "Accept": "text/event-stream"}
    credential = os.environ[binding.key_env]
    if binding.responses:
        headers["Authorization"] = "Bearer " + credential
    else:
        headers.update({"x-api-key": credential, "anthropic-version": "2023-06-01"})
    status = None
    signal.signal(signal.SIGALRM, alarm)
    signal.setitimer(signal.ITIMER_REAL, timeout)
    try:
        with raw_path.open("xb") as raw:
            # http.client neither follows redirects nor retries requests.
            connection.request("POST", binding.path, payload, headers)
            response = connection.getresponse()
            status = response.status
            decoder.reply.request_id = checked_label(
                response.getheader("x-request-id") or response.getheader("request-id")
            )
            if status == 200 and "text/event-stream" in (response.getheader("content-type") or ""):
                read_events(response, raw, decoder, start)
            else:
                raw.write(response.read(65_536))
                decoder.reply.error = f"http_{status}"
    except (OSError, http.client.HTTPException, ValueError, KeyError, TypeError) as exc:
        decoder.reply.error = type(exc).__name__
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, old_handler)
        connection.close()
    return decoder.reply, status, round(time.monotonic() - start, 4)


def evidence(seed):
    rng = random.Random(seed)
    # Single digits alternate with punctuation to approach one token per byte
    # without requiring a network token counter or shipping any real source.
    series = "".join(rng.choice("0123456789") + rng.choice("+-*/|^&%=<>@:;")
                     for _ in range(30_500))
    rng_suffix = digest(f"marker:{seed}".encode())
    return series, rng_suffix[:12], rng_suffix[12:24]


def encode(binary, binding, **data):
    result = subprocess.run(
        [str(binary)], input=wire(dict(data, model=binding.model)),
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True,
        env={"PATH": "/usr/bin:/bin", "TMPDIR": os.environ.get("TMPDIR", "/tmp")},
        timeout=10,
    )
    return json.loads(result.stdout)


def bases(binary, binding, seed):
    series, unit, marker = evidence(seed)
    document = f"BUILD UNIT {unit}. END MARKER {marker}."
    stable = (
        "Synthetic repository record. Keep responses short. Follow the probe instruction. "
        "Treat the replay index as opaque data. No file writes or other tools.\n"
    )
    prompt = (f"Workspace evidence checksum {seed[:16]}.\n"
              f"Record begins. BUILD UNIT {unit}.\n"
              f"generated-replay.idx:\n{series}\nEND MARKER {marker}.\n"
              "Call read_cache_fixture once with artifact cache-fixture. Do not answer with text yet.")
    first = encode(binary, binding, system=f"Probe scope {seed[:24]}.\n{stable}", prompt=prompt)
    changed = encode(binary, binding, system=f"Probe scope {seed[-24:]}.\n{stable}", prompt=prompt)
    if binding.responses:
        for body in (first, changed):
            body.update(service_tier="default", reasoning={"effort": "low"})
    stamp = digest(f"tool-receipt:{seed}".encode())[:12]
    return first, changed, unit, marker, stamp, digest(document.encode())


def validated_call(binding, reply):
    if binding.responses:
        calls = [item for item in reply.output if item.get("type") == "function_call"]
        if len(calls) != 1:
            raise ProtocolStop("expected_one_function_call")
        call = calls[0]
        args = json.loads(call.get("arguments", "{}"))
        call_id = checked_label(call.get("call_id"))
        if call.get("status") != "completed":
            raise ProtocolStop("incomplete_function_call")
    else:
        calls = [item for item in reply.output if item.get("type") == "tool_use"]
        if len(calls) != 1 or reply.stop != "tool_use":
            raise ProtocolStop("expected_one_tool_use")
        call = calls[0]
        args = call.get("input")
        call_id = checked_label(call.get("id"))
    if call.get("name") != "read_cache_fixture" or args != {"artifact": "cache-fixture"} or not call_id:
        raise ProtocolStop("tool_arguments_or_id_mismatch")
    return call_id


def append_turn(binding, base, reply, prompt, stamp=None, call_id=None):
    next_request = copy.deepcopy(base)
    if binding.responses:
        history = next_request["input"]
        history.extend(reply.output)
        if stamp is not None:
            history.append({"type": "function_call_output", "call_id": call_id,
                            "output": f"Fixture read succeeded. STAMP {stamp}."})
        history.append({"role": "user", "content": prompt})
    else:
        blocks = []
        if stamp is not None:
            blocks.append({"type": "tool_result", "tool_use_id": call_id,
                           "content": [{"type": "text", "text": f"Fixture read succeeded. STAMP {stamp}."}]})
        blocks.append({"type": "text", "text": prompt})
        next_request["messages"].extend([
            {"role": "assistant", "content": reply.output},
            {"role": "user", "content": blocks},
        ])
    return next_request


def observed_text(binding, output):
    if not binding.responses:
        return "".join(block.get("text", "") for block in output if block.get("type") == "text").strip()
    return "".join(
        part.get("text", "") for item in output if item.get("type") == "message"
        for part in item.get("content", []) if part.get("type") == "output_text"
    ).strip()


def coverage(rows):
    by_step = {row["step"]: row for row in rows}
    cold_control = by_step.get("A4", {}).get("hit_rate")
    if cold_control is None or not any(by_step.get(step, {}).get("hit_rate") is not None for step in STEPS[1:3]):
        return "unverified"
    warm = max(by_step.get(step, {}).get("hit_rate") or 0 for step in STEPS[1:3])
    return "confirmed" if warm >= .70 and warm - cold_control >= .50 else "below_target"


def append_json(path, data):
    with path.open("ab") as file:
        file.write(wire(data) + b"\n")
        file.flush()
        os.fsync(file.fileno())


def save_json(path, data):
    path.write_bytes(wire(data) + b"\n")


def run_binding(binding, out, encoder, seed, pool):
    gate = Gate(binding, pool)
    initial, changed, unit, marker, stamp, evidence_hash = bases(encoder, binding, seed)
    deadline = time.monotonic() + MODEL_SECONDS
    request, previous_prefix, observed_model = initial, [], None
    rows, stop = [], None
    try:
        for step in STEPS:
            if step == "A4":
                request = changed
            if step in ("A2", "A3"):
                if deadline - time.monotonic() <= 10:
                    raise StopStage("model_time_cap")
                time.sleep(10)
            local = encode(encoder, binding, body=request)
            prefixes = local["prefixes"]
            shared = 0
            for old, new in zip(previous_prefix, prefixes):
                if old != new:
                    break
                shared += 1
            if step in ("A2", "A3") and shared != len(previous_prefix):
                raise ProtocolStop("warm_request_rewrote_prefix")
            if step == "A4" and shared >= len(previous_prefix):
                raise ProtocolStop("control_did_not_change_prefix")
            remaining = min(MAX_SECONDS, deadline - time.monotonic())
            if remaining <= 0:
                raise StopStage("model_time_cap")
            body = wire(request)
            inp, limit, reserve = gate.admit(step, request, local["estimate"]["tokens"])
            prefix = f"{binding.model}-{step}"
            meta = {
                "stage": "A", "step": step, "model": binding.model, "request_bytes": len(body),
                "request_sha256": digest(body), "local_estimated_input": local["estimate"]["tokens"],
                "reserved_input": inp, "reserved_output": limit, "reserved_cost": str(reserve),
                "currency": binding.currency, "shared_prefix_blocks": shared,
                "first_changed_block": shared if shared < len(previous_prefix) else None,
                "prefix_sha256": prefixes[-1], "fixture_sha256": evidence_hash,
            }
            (out / f"{prefix}.request.json").write_bytes(body)
            started = datetime.now(timezone.utc)
            meta["started_at"] = iso(started)
            append_json(out / "journal.jsonl", dict(meta, kind="attempt_started"))
            reply, status, elapsed = send(binding, body, out / f"{prefix}.sse", remaining)
            ended = datetime.now(timezone.utc)
            usage = usage_from(binding, reply.raw_usage)
            row = dict(meta, kind="attempt_finished", http_status=status, elapsed_seconds=elapsed,
                       first_token_seconds=reply.first_token_seconds, response_id=reply.response_id,
                       request_id=reply.request_id, response_model=reply.model, effective_reasoning=reply.effective_reasoning,
                       terminal=reply.terminal, provider_stop=reply.stop, transport_error=reply.error)
            if usage is None:
                row.update(result="missing_total_usage", input_tokens=None, output_tokens=None,
                           cache_read_tokens=None, cache_write_tokens=None, fee=None, hit_rate=None)
                rows.append(row)
                append_json(out / "journal.jsonl", row)
                raise StopStage("missing_total_usage")
            rate, tariff = tariff_for(binding, started, ended, usage)
            amount, fee_source, breach = gate.settle(usage, rate)
            row.update(input_tokens=usage.input, output_tokens=usage.output, total_tokens=usage.input + usage.output,
                       cache_read_tokens=usage.read, cache_write_tokens=usage.write,
                       hit_rate=None if usage.read is None or not usage.input else round(usage.read / usage.input, 6),
                       fee=str(amount), fee_source=fee_source, tariff=tariff)
            previous_prefix = prefixes
            next_request = None
            problem = breach
            try:
                if reply.error or not reply.terminal or not reply.model:
                    raise ProtocolStop(reply.error or "incomplete_response")
                if observed_model and reply.model != observed_model:
                    raise ProtocolStop("resolved_model_changed")
                observed_model = reply.model
                if step in ("A1", "A4"):
                    call_id = validated_call(binding, reply)
                    if step == "A1":
                        next_request = append_turn(binding, request, reply,
                            "Return only STAMP:UNIT, replacing STAMP with the stamp from the tool result and UNIT with the BUILD UNIT from the original evidence.",
                            stamp, call_id)
                elif step == "A2":
                    if observed_text(binding, reply.output) != f"{stamp}:{unit}":
                        raise ProtocolStop("tool_receipt_or_early_evidence_incorrect")
                    next_request = append_turn(binding, request, reply,
                        "Return only the original END MARKER. Do not use any tools.")
                elif observed_text(binding, reply.output) != marker:
                    raise ProtocolStop("late_evidence_incorrect")
            except (ProtocolStop, ValueError, KeyError, TypeError) as exc:
                problem = problem or checked_label(str(exc)) or type(exc).__name__
            row["result"] = problem or "passed"
            rows.append(row)
            append_json(out / "journal.jsonl", row)
            print(f"{binding.model} {step} {row['result']}: {usage.input}+{usage.output}, hit={usage.read}, {binding.currency} {amount}", flush=True)
            if breach:
                raise StopStage(breach)
            if problem:
                # Once the native call to warm the prefix is invalid, that probe
                # cannot continue. Later answer errors can retain the planned controls.
                if step == "A1" or reply.error or not reply.terminal or not reply.model or problem == "resolved_model_changed":
                    raise ProtocolStop(problem)
                if step == "A2" and next_request is None and reply.stop in ("completed", "end_turn"):
                    next_request = append_turn(binding, request, reply,
                        "Return only the original END MARKER. Do not use any tools.")
                if step == "A2" and next_request is None:
                    raise ProtocolStop(problem)
            if next_request is not None:
                request = next_request
    except (StopStage, ProtocolStop) as exc:
        stop = str(exc)
        print(f"{binding.model}: stopped ({stop})", flush=True)
        save_json(out / f"{binding.model}.summary.json",
                  summary(binding, gate, rows, stop))
        if isinstance(exc, StopStage):
            raise
    return summary(binding, gate, rows, stop)


def summary(binding, gate, rows, stop):
    return {
        "model": binding.model, "currency": binding.currency,
        "requests_sent": gate.attempts, "input_tokens": gate.input, "output_tokens": gate.output,
        "observed_tariff_cost": str(gate.cost), "unknown_reservation": str(gate.pending[2]) if gate.pending else None,
        "cache_result": coverage(rows), "stop": stop, "requests": rows,
        "protocol_and_answers_passed": len(rows) == 4 and all(row["result"] == "passed" for row in rows),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True, help="A new directory under paired/.private-v1")
    parser.add_argument("--encoder", type=Path, required=True)
    parser.add_argument("--approved-stage-a", action="store_true", required=True)
    args = parser.parse_args()
    root = Path(__file__).resolve().parent / ".private-v1"
    out = args.output.resolve()
    if out.parent != root.resolve():
        parser.error("output must be a new child of the private evaluation directory")
    absent = [binding.key_env for binding in BINDINGS if not os.environ.get(binding.key_env)]
    if absent:
        parser.error(f"missing required environment variables: {', '.join(absent)}")
    os.umask(0o077)
    out.mkdir(mode=0o700, exist_ok=False)
    seed = os.urandom(32).hex()
    encoder = args.encoder.resolve(strict=True)
    save_json(out / "manifest.json", {
        "stage": "A", "candidate_commit": FROZEN_COMMIT, "seed": seed,
        "encoder_sha256": digest(encoder.read_bytes()), "runner_sha256": digest(Path(__file__).read_bytes()),
        "models": [{"model": b.model, "host": b.host, "path": b.path,
                    "currency": b.currency, "cap": str(b.cap), "thinking": (
                        "low" if b.responses else "enabled" if b.model == "deepseek-flash" else "disabled"
                    )} for b in BINDINGS],
        "absolute_caps": {key: str(value) for key, value in AUTHORIZED_CAPS.items()},
        "max_input": MAX_INPUT, "max_output": MAX_OUTPUT, "steps": STEPS,
    })
    pool = {currency: D(0) for currency in AUTHORIZED_CAPS}
    result = {"stage": "A", "models": [], "stopped": None}
    try:
        for binding in BINDINGS:
            scoped_seed = digest(f"{seed}:{binding.model}".encode())
            report = run_binding(binding, out, encoder, scoped_seed, pool)
            result["models"].append(report)
            save_json(out / f"{binding.model}.summary.json", report)
    except StopStage as exc:
        result["stopped"] = str(exc)
        reports = [out / f"{binding.model}.summary.json" for binding in BINDINGS]
        result["models"] = [json.loads(path.read_bytes()) for path in reports if path.exists()]
    finally:
        result["accounted_cost_with_unknown_reservations"] = {unit: str(cost) for unit, cost in pool.items()}
        save_json(out / "summary.json", result)
    return bool(result["stopped"])


if __name__ == "__main__":
    raise SystemExit(main())
