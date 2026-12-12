"""JG-0226 B only: bounded long inputs and interrupted-workspace recovery."""
import argparse
from dataclasses import dataclass, field
from datetime import datetime, timezone
from decimal import Decimal as D
import hashlib
import json
import os
from pathlib import Path
import random
import re
import selectors
import subprocess
import time

import phase_a as protocol
from shared import environment

STEPS = ("B1", "B2", "B3", "B4", "B5")
WINDOWS = {
    "gpt-6.2-sol": (920_000, 870_000, 910_000, 883_000, D("8")),
    "deepseek-flash": (1_000_000, 925_000, 980_000, 947_000, D(".55")),
    "glm-5.4": (970_000, 900_000, 955_000, 922_000, D("14")),
}
CURRENCY_CAP = {"USD": D("8.55"), "CNY": D("14")}
OUTPUT_CAP = 4_000
TIME_CAP = 1_800
SOURCE = "pub const WINDOW_THRESHOLD: u8 = 7;\n"
STALE = "pub const WINDOW_THRESHOLD: u8 = 6;\n"
EXPECTED = "pub const WINDOW_THRESHOLD: u8 = 8;\n"
CHECK = ["/usr/bin/grep", "-Fx", EXPECTED.strip(), "src/lib.rs"]
PRIVATE = Path(__file__).resolve().parent / ".private-v1"


class Rejected(Exception):
    """A planned probe could not pass its non-budget acceptance condition."""


@dataclass
class Gate:
    binding: protocol.Binding
    pool: dict
    attempted: list = field(default_factory=list)
    input: int = 0
    output: int = 0
    spent: D = D(0)
    pending: tuple | None = None

    @property
    def limits(self):
        return (272_000, WINDOWS[self.binding.model][0], 96_000, 96_000, 96_000)

    def admit(self, step, request, estimate):
        if self.pending:
            raise protocol.StopStage("unknown_usage_reservation_held")
        order = STEPS.index(step)
        self._check_order(step, order)
        body = protocol.wire(request)
        # Controlled near one-token-per-byte ASCII plus a provider-framing allowance.
        estimate = max(estimate, len(body) + protocol.FRAMING_ALLOWANCE)
        field = "max_output_tokens" if self.binding.responses else "max_tokens"
        output = protocol.counter(request.get(field))
        if (request.get("model") != self.binding.model or not request.get("stream")):
            raise protocol.StopStage("binding_or_stream_configuration_changed")
        if estimate > self.limits[order] or output is None or not 1 <= output <= OUTPUT_CAP:
            raise protocol.StopStage("per_request_token_cap")
        if self.input + estimate > sum(self.limits) or self.output + output > 5 * OUTPUT_CAP:
            raise protocol.StopStage("model_token_cap")
        rate = self.binding.tariff
        if self.binding.responses and estimate > 272_000:
            rate = (2 * rate[0], 2 * rate[1], 2 * rate[2], D("1.5") * rate[3])
        reserve = (estimate * max(rate[:3]) + output * rate[3]) / 1_000_000
        currency = self.binding.currency
        if self.spent + reserve > WINDOWS[self.binding.model][4] or self.pool[currency] + reserve > CURRENCY_CAP[currency]:
            raise protocol.StopStage("currency_cap")
        self.attempted.append(step)
        self.pending = (estimate, output, reserve)
        self.pool[currency] += reserve
        return body, self.pending

    def _check_order(self, step, order):
        if (step in self.attempted or self.attempted and order <= STEPS.index(self.attempted[-1])
                or (step == "B2" and "B1" not in self.attempted)
                or (step == "B4" and "B3" not in self.attempted)
                or (step == "B5" and "B4" not in self.attempted)):
            raise protocol.StopStage("unplanned_or_duplicate_attempt")

    def settle(self, usage, started, ended):
        if usage is None:
            raise protocol.StopStage("missing_total_usage")
        inp, out, held = self.pending
        self.pending = None
        rates, tariff = protocol.tariff_for(self.binding, started, ended, usage)
        amount, source = usage.cost(rates)
        self.input += usage.input
        self.output += usage.output
        self.spent += amount
        self.pool[self.binding.currency] += amount - held
        excess = usage.input > inp or usage.output > out or amount > held
        if self.spent > WINDOWS[self.binding.model][4] or self.pool[self.binding.currency] > CURRENCY_CAP[self.binding.currency]:
            excess = True
        return amount, source, tariff, excess


@dataclass
class Case:
    root: Path
    model: str
    fixture: dict
    anchors: dict = field(default_factory=dict)
    expected: dict = field(default_factory=dict)
    corpus_bytes: int = 0

    @property
    def repo(self):
        return self.root / "repo"

    def prepare(self, files):
        self.repo.mkdir(parents=True)
        for name, content in files.items():
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
        git(self.repo, "init", "-q", "-b", "main")
        git(self.repo, "add", "-A")
        git(self.repo, "-c", "user.name=JG fixture", "-c", "user.email=fixture@example.invalid",
            "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null",
            "commit", "-qm", "Synthetic long-window fixture")
        self.write()

    def write(self):
        protocol.save_json(self.root / "fixture.json", self.fixture)


def git(root, *args):
    # Fixture commit metadata participates in the rendered workspace fingerprint.
    stamp = "2000-01-01T00:00:00Z"
    env = dict(environment(), GIT_AUTHOR_DATE=stamp, GIT_COMMITTER_DATE=stamp)
    return subprocess.run(["/usr/bin/git", "-C", str(root), *args], check=True, timeout=12,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env).stdout.strip()


def padding(rng, count):
    # Same dense digits and punctuation as A, plus a small identifier segment
    # to offset the adapter estimator's framing margin near the Sol input cap.
    dense = (count * 92 // 100) // 2
    chars = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
    return ("".join(rng.choice("0123456789") + rng.choice("+-*/|^&%=<>@:;") for _ in range(dense))
            + "".join(rng.choice(chars) for _ in range(count - dense * 2)))


def task(goal, criteria=()):
    return {"id": "stage-b-probe", "revision": 1, "goal": goal, "constraints": [],
            "acceptance_criteria": list(criteria), "allowed_commands": []}


def base_fixture(model, acceptance, steps, tools, seconds=240):
    return {"model": model, "task": acceptance, "seed_paths": [], "steps": steps,
            "tools": tools, "request_seconds": seconds, "through_pressure": False,
            "stop_after_write": False, "resume": False}


def long_case(root, model, size, seed, step, *, pad=padding):
    rng = random.Random(seed)
    region = hashlib.sha256(f"region:{seed}".encode()).hexdigest()[:10]
    factor, offset, base = rng.randint(11, 30), rng.randint(4, 90), rng.randint(24, 80)
    anchors = {"early": f"ACTIVE BASE region={region} quantity={base}",
               "middle": f"ACTIVE MULTIPLIER factor={factor}",
               "late": f"ACTIVE ADJUSTMENT delta={offset}"}
    expected = {"region": region, "factor": factor, "adjustment": offset,
                "result": base * factor + offset}
    prompt = (
        "Read the already supplied settled observations from generated/part-01.idx, "
        "generated/part-05.idx and generated/part-09.idx. The current ACTIVE rows identify "
        "one region and its base quantity, multiplier and adjustment. Ignore ROW RETIRED and opaque "
        "generated replay indexes. Calculate base quantity times the multiplier plus the adjustment. "
        "Return one JSON object with exactly these four keys: region, factor, adjustment, result. "
        "Use integer values for factor, adjustment, and result. Do not use a tool."
    )
    integrity = {"id": "fixture-present", "requirement": "The seeded read-only fixture is present.",
                 "argv": ["/bin/test", "-f", "generated/part-09.idx"]}
    fixture = base_fixture(model, task(prompt, [integrity]), 1, 0, 600 if step == "B2" else 240)
    files = {}
    for i in range(9):
        name = f"generated/part-{i+1:02d}.idx"
        before = pad(rng, size // 90)
        after = pad(rng, size // 9 - size // 90)
        current = {0: anchors["early"], 4: anchors["middle"], 8: anchors["late"]}.get(i, "INDEX DATA")
        old = {0: f"ROW RETIRED BASE region={region[::-1]} quantity={base+3}",
               4: f"ROW RETIRED MULTIPLIER factor={factor+1}",
               8: f"ROW RETIRED ADJUSTMENT delta={offset+2}"}.get(i, "ROW RETIRED")
        files[name] = f"replay index\n{before}\n{current}\n{old}\n{after}\n"
    fixture["seed_paths"] = list(files)
    case = Case(root, model, fixture, anchors, expected, size)
    case.prepare(files)
    return case


def recovery_case(root, model, seed):
    rng = random.Random(seed)
    acceptance = {"id":"threshold", "requirement":"The Rust threshold is exactly 8.", "argv":CHECK}
    goal = (
        "Update only the single constant in `src/lib.rs` from 7 to 8. You already have the exact source "
        "and SHA-256 of the current file in the source view after checkpointing. Call apply_patch once, "
        "using that current SHA-256 and the full Rust source line as old and the updated line as new. "
        "An older read showed 6 and is stale. After recovery, verify the registered criterion threshold "
        "if it is unverified and then finish. Never write again after a successful patch."
    )
    fixture = base_fixture(model, task(goal, [acceptance]), 1, 1)
    fixture.update(through_pressure=True, stop_after_write=True)
    files = {"src/lib.rs": SOURCE}
    for i in range(5):
        files[f"generated/work-{i}.idx"] = padding(rng, 25_000) + "\n"
    fixture["seed_paths"] = list(files)
    case = Case(root, model, fixture)
    case.prepare(files)
    (root / "previous-source").write_text(STALE)
    return case


def declared_json(text):
    text = text.strip()
    fenced = re.fullmatch(r"\x60{3}(?:json)?\s*\n(.*?)\n?\x60{3}", text, re.DOTALL | re.IGNORECASE)
    return json.loads(fenced.group(1) if fenced else text)


def strict_patch(arguments):
    return any(arguments == {"edits": [{
        "path": "src/lib.rs", "expected_sha256": protocol.digest(SOURCE.encode()),
        "old": old, "new": new,
    }]} for old, new in ((SOURCE, EXPECTED), (SOURCE.strip(), EXPECTED.strip())))


def choose_turn(binding, reply, step, expected):
    if reply.error or not reply.terminal or not reply.model:
        raise Rejected(reply.error or "incomplete_protocol_reply")
    if binding.responses:
        calls = [part for part in reply.output if part.get("type") == "function_call"]
    else:
        calls = [part for part in reply.output if part.get("type") == "tool_use"]
    text = protocol.observed_text(binding, reply.output)
    if step in ("B1", "B2"):
        if calls:
            raise Rejected("unexpected_tool_in_window_probe")
        try:
            parsed = declared_json(text)
        except (ValueError, TypeError):
            raise Rejected("evidence_not_valid_json") from None
        if not isinstance(parsed, dict) or parsed != expected or any(
                type(parsed[key]) is not int for key in ("factor", "adjustment", "result")):
            raise Rejected("evidence_incorrect")
    if not calls:
        if step == "B3":
            raise Rejected("required_patch_missing")
        return {"action": "finish", "message": text or "Provider completed."}, False
    if len(calls) != 1 or step not in ("B3", "B4"):
        raise Rejected("unexpected_tool_batch")
    call = calls[0]
    if binding.responses:
        if call.get("status") != "completed":
            raise Rejected("incomplete_native_tool")
        try:
            arguments = json.loads(call["arguments"])
        except (ValueError, KeyError, TypeError):
            raise Rejected("invalid_native_tool_arguments") from None
        call_id = protocol.checked_label(call.get("call_id"))
    else:
        if reply.stop != "tool_use":
            raise Rejected("incomplete_native_tool")
        arguments = call.get("input")
        call_id = protocol.checked_label(call.get("id"))
    name = call.get("name")
    allowed = (name == "apply_patch" and strict_patch(arguments) if step == "B3"
               else name == "verify" and arguments == {"criterion_id": "threshold"})
    if not allowed or not call_id:
        raise Rejected("unexpected_or_stale_tool_arguments")
    return {"action": "tool_batch", "calls": [
        {"call": dict(arguments, tool=name),
         "provider_call": {"call_id": call_id, "name": name,
                           "arguments": call["arguments"] if binding.responses else json.dumps(arguments)}}
    ]}, True


def persist_replay(binding, directory, output):
    if binding.model == "glm-5.4":
        return None
    encoded = protocol.wire(output)
    if len(encoded) > 1_048_576:
        raise Rejected("native_replay_too_large")
    ref = protocol.digest(encoded)
    dest = Path(directory) / ref
    if not dest.exists():
        with dest.open("xb") as file:
            file.write(encoded)
            file.flush()
            os.fsync(file.fileno())
        dest.chmod(0o600)
    return ref


def locations(payload, anchors):
    points = {}
    for label, marker in anchors.items():
        quoted = marker.encode()
        if payload.count(quoted) != 1:
            raise Rejected("anchor_missing_or_repeated_in_encoded_input")
        points[label] = round(payload.index(quoted) / len(payload), 5)
    if not (0 < points["early"] < .25 and .33 < points["middle"] < .67 and .75 < points["late"] < 1):
        raise Rejected("anchor_positions_out_of_range")
    return points


@dataclass
class Trial:
    binding: protocol.Binding
    gate: Gate
    folder: Path
    executable: Path
    stop_at: float
    transport: object = protocol.send
    observed_model: str | None = None
    rows: list = field(default_factory=list)

    def exchange(self, case, step, packet, events):
        expected = case.expected
        request = json.loads(packet["request"])
        if self.binding.responses:
            request.update(service_tier="default", reasoning={"effort": "low"})
        if step == "B3":
            checkpoint = next((e for e in events if e["kind"] == "context_checkpointed"), None)
            if not checkpoint or "source_view" not in packet["request"] or SOURCE.strip() not in packet["request"]:
                raise Rejected("checkpoint_or_current_source_missing")
            if protocol.digest(SOURCE.encode()) not in packet["request"]:
                raise Rejected("current_source_digest_missing")
        body = protocol.wire(request)
        points = locations(body, case.anchors) if case.anchors else {}
        remaining = min(600 if step == "B2" else 240, self.stop_at - time.monotonic())
        if remaining <= 0:
            raise protocol.StopStage("model_time_cap")
        body, (inp, out, reserved) = self.gate.admit(step, request, packet["estimated_input"])
        start = datetime.now(timezone.utc)
        row = {"step": step, "model": self.binding.model, "started_at": protocol.iso(start),
               "request_bytes": len(body), "request_sha256": protocol.digest(body),
               "estimated_input": packet["estimated_input"], "reserved_input": inp,
               "reserved_output": out, "reserved_fee": str(reserved), "currency": self.binding.currency,
               "marker_wire_fractions": points}
        (self.folder / f"{step}.request.json").write_bytes(body)
        protocol.append_json(self.folder / "journal.jsonl", dict(row, kind="attempt_started"))
        reply, status, elapsed = self.transport(self.binding, body, self.folder / f"{step}.sse", remaining)
        usage = protocol.usage_from(self.binding, reply.raw_usage)
        row.update(http_status=status, elapsed_seconds=elapsed, provider_model=reply.model,
                   provider_stop=reply.stop, transport_error=reply.error, terminal=reply.terminal)
        self.rows.append(row)
        error = None
        try:
            amount, source, tariff, excess = self.gate.settle(usage, start, datetime.now(timezone.utc))
            row.update(input_tokens=usage.input, output_tokens=usage.output,
                       total_tokens=usage.input+usage.output, cache_read_tokens=usage.read,
                       cache_write_tokens=usage.write, fee=str(amount), fee_source=source, tariff=tariff)
            if excess:
                raise protocol.StopStage("reported_usage_exceeded_reservation")
            if self.observed_model and reply.model and self.observed_model != reply.model:
                raise Rejected("resolved_model_changed")
            if reply.model:
                self.observed_model = reply.model
            turn, native = choose_turn(self.binding, reply, step, expected)
            if step == "B1" and usage.input < 220_000:
                raise Rejected("medium_window_below_target")
            if step == "B2":
                _, floor, ceiling, _, _ = WINDOWS[self.binding.model]
                if not floor <= usage.input <= ceiling:
                    raise Rejected("near_window_outside_target")
            replay = persist_replay(self.binding, packet["replay_path"], reply.output) if native else None
            row["result"] = "passed"
        except Rejected as exc:
            row["result"] = str(exc)
            error = {"kind": "permanent", "message": str(exc),
                     "usage": None if usage is None else {"input_tokens": usage.input, "output_tokens": usage.output}}
            turn, replay = None, None
        except protocol.StopStage as exc:
            row["result"] = str(exc)
            raise
        finally:
            protocol.append_json(self.folder / "journal.jsonl", dict(row, kind="attempt_finished"))
            print(f"{self.binding.model} {step} {row['result']} "
                  f"{row.get('input_tokens')}+{row.get('output_tokens')} {self.binding.currency} {row.get('fee')}",
                  flush=True)
        return {"turn": turn, "assistant_replay": replay, "error": error,
                "usage": {"input_tokens": usage.input, "output_tokens": usage.output},
                "cache_usage": {"read_tokens": usage.read, "written_tokens": usage.write}}

    def drive(self, case, steps):
        events, report = [], None
        profile = "(version 1) (allow default) (deny network*)"
        stderr = case.root / f"{steps[0]}-stderr.log"
        runtime_events = self.folder / f"{steps[0]}-events.jsonl"
        calls = iter(steps)
        env = {"PATH": "/usr/bin:/bin", "HOME": str(case.root), "TMPDIR": str(case.root),
               "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}
        driver = ["/usr/bin/sandbox-exec", "-p", profile, str(self.executable), str(case.root)]
        with stderr.open("wb") as err, subprocess.Popen(
            driver, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err, env=env,
        ) as child:
            finish_at = min(self.stop_at, time.monotonic() + sum(620 if step == "B2" else 260 for step in steps))
            try:
                with selectors.DefaultSelector() as selected:
                    selected.register(child.stdout, selectors.EVENT_READ)
                    pending = bytearray()
                    while selected.select(max(0, finish_at - time.monotonic())):
                        block = os.read(child.stdout.fileno(), 65_536)
                        if not block:
                            break
                        pending.extend(block)
                        while (boundary := pending.find(b"\n")) >= 0:
                            packet = json.loads(pending[:boundary])
                            del pending[:boundary + 1]
                            if "event" in packet:
                                event = packet["event"]
                                events.append(event)
                                protocol.append_json(runtime_events, event)
                            elif "report" in packet:
                                report = packet["report"]
                            else:
                                step = next(calls, None)
                                if step is None:
                                    raise protocol.StopStage("unplanned_or_duplicate_attempt")
                                answer = self.exchange(case, step, packet, events)
                                child.stdin.write(protocol.wire(answer) + b"\n")
                                child.stdin.flush()
                if child.poll() is None:
                    child.wait(timeout=4)
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait()
        return child.returncode, events, report


def independently_verify(case, events_write, events_resume, report):
    path = case.repo / "src/lib.rs"
    checks = [event for event in events_resume if event["kind"] == "tool_finished"
              and event["result"].get("verification_evidence", {}).get("criterion_id") == "threshold"
              and event["result"]["status"] == "ok"]
    started_writes = [e for e in [*events_write, *events_resume] if e["kind"] == "tool_started"
                      and isinstance(e["intent"]["effect"], dict)
                      and "files" in e["intent"]["effect"]]
    criteria = (report or {}).get("verified_checks", [])
    fingerprint = ((report or {}).get("workspace_snapshot") or {}).get("fingerprint")
    return {
        "exact_file": path.read_text() == EXPECTED, "changed_only_target": git(case.repo, "diff", "--name-only") == "src/lib.rs",
        "actual_writes": len(started_writes), "verification_receipts": len(checks),
        "proof_matches_final_snapshot": bool(checks and criteria and fingerprint and
            checks[-1]["result"]["verification_evidence"]["after"]["fingerprint"] == fingerprint),
        "interrupted_previous_run": any(e["kind"] == "run_settled" and e["report"]["outcome"] == "interrupted"
                                        for e in events_resume),
        "outcome": (report or {}).get("outcome"),
    }


def calibrated_corpus(first, medium, model):
    cap, floor, _, target, _ = WINDOWS[model]
    measured_bytes = first["request_bytes"]
    wire_target = min(round(measured_bytes * target / first["input_tokens"]), cap - 5_500)
    projected_tokens = round(wire_target * first["input_tokens"] / measured_bytes)
    if projected_tokens < floor:
        raise Rejected("near_floor_cannot_fit_measured_token_density")
    # The native tool catalog, instructions and record wrappers are constant-sized.
    return wire_target - (measured_bytes - medium.corpus_bytes)


def execute_model(trial, seed, omit_near=False):
    binding = trial.binding
    out = trial.folder
    stage_result = {}
    medium = long_case(out / "medium", binding.model, 244_000, seed + "-medium", "B1")
    try:
        _, _, report = trial.drive(medium, ("B1",))
        stage_result["B1"] = report and report["outcome"]
    except Rejected as exc:
        stage_result["B1"] = str(exc)
    first = next((row for row in trial.rows if row["step"] == "B1"), {})
    if first.get("result") == "passed" and not omit_near:
        try:
            scaled = calibrated_corpus(first, medium, binding.model)
            near = long_case(out / "near", binding.model, scaled, seed + "-near", "B2")
            _, _, report = trial.drive(near, ("B2",))
            stage_result["B2"] = report and report["outcome"]
        except Rejected as exc:
            stage_result["B2"] = str(exc)
    else:
        stage_result["B2"] = "medium_gate_or_offline_smoke"
    case = recovery_case(out / "recovery", binding.model, seed + "-recovery")
    try:
        code, events, report = trial.drive(case, ("B3",))
        checkpoints = [e for e in events if e["kind"] == "context_checkpointed"]
        patched = (case.repo / "src/lib.rs").read_text() == EXPECTED
        stage_result["B3"] = {"exit": code, "checkpoints": [item["checkpoint"] for item in checkpoints],
                              "durable_write": code == 86 and patched}
        if code == 86 and patched:
            case.fixture.update(resume=True, stop_after_write=False, steps=2, tools=1)
            case.write()
            _, resumed_events, final = trial.drive(case, ("B4", "B5"))
            stage_result["recovery"] = independently_verify(case, events, resumed_events, final)
    except Rejected as exc:
        stage_result["recovery"] = str(exc)
    return stage_result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--approved-stage-b", required=True, action="store_true")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--driver", required=True, type=Path)
    args = parser.parse_args()
    out = args.output.resolve()
    if out.parent != PRIVATE.resolve():
        parser.error("use a new child of the private evaluation directory")
    absent = [b.key_env for b in protocol.BINDINGS if not os.environ.get(b.key_env)]
    if absent:
        parser.error("missing required credential environment variables")
    os.umask(0o077)
    out.mkdir(mode=0o700, exist_ok=False)
    driver = args.driver.resolve(strict=True)
    seed = os.urandom(32).hex()
    pool = {unit: D(0) for unit in CURRENCY_CAP}
    protocol.save_json(out / "manifest.json", {"stage": "B", "candidate_commit": protocol.FROZEN_COMMIT,
        "driver_sha256": protocol.digest(driver.read_bytes()), "seed": seed,
        "runner_sha256": protocol.digest(Path(__file__).read_bytes()),
        "currency_caps": {k: str(v) for k,v in CURRENCY_CAP.items()}, "steps": STEPS})
    report = {"stage": "B", "models": [], "stage_stop": None}
    for binding in protocol.BINDINGS:
        folder = out / binding.model
        folder.mkdir()
        trial = Trial(binding, Gate(binding, pool), folder, driver, time.monotonic() + TIME_CAP)
        row = {"model": binding.model, "requests": trial.rows}
        report["models"].append(row)
        try:
            row["acceptance"] = execute_model(trial, protocol.digest(f"{seed}:{binding.model}".encode()))
        except (protocol.StopStage, OSError, subprocess.SubprocessError, ValueError) as exc:
            row["stop"] = str(exc)
            report["stage_stop"] = str(exc)
        row["spent"] = str(trial.gate.spent)
        row["held"] = str(trial.gate.pending[2]) if trial.gate.pending else None
        row["currency"] = binding.currency
        report["accounted_cost"] = {unit: str(total) for unit, total in pool.items()}
        protocol.save_json(out / "summary.json", report)
        if report["stage_stop"]:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
