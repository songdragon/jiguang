"""Run the frozen C-stage pairs using only approved GLM-5.4 Messages traffic."""
import argparse
from dataclasses import dataclass, field
from datetime import datetime, timezone
from decimal import Decimal as D
import json
import os
from pathlib import Path, PurePosixPath
import selectors
import subprocess
import time

import phase_a as api
import phase_c_judge as judge
from shadow_meter import DEFAULT_MARGIN_BPS, InputEstimate

BINDING = api.BINDINGS[2]
CAP = D("33")
FIXTURES = Path(__file__).resolve().parent / ".private-v1"
CASES = {
    "C1": dict(input=260_000, output=40_000, output_per_request=16_384,
               steps=12, tools=40, seconds=1_200, arms=("minimal", "jiguang")),
    "C2": dict(input=1_080_000, output=120_000, output_per_request=32_768,
               steps=24, tools=100, seconds=3_000, arms=("jiguang", "minimal")),
}
PROFILE_ORDER = {"C1": ("baseline-v1", "baseline-v2"), "C2": ("baseline-v2", "baseline-v1")}


def comparison_cases(profile_comparison):
    if profile_comparison:
        return {case: dict(limits, arms=PROFILE_ORDER[case]) for case, limits in CASES.items()}
    return CASES


class ArmLimit(Exception):
    pass


class ScopeDenied(ValueError):
    pass


def directional_token_limits(limits):
    return {"input_tokens": limits["input"], "output_tokens": limits["output"],
            "input_margin_bps": DEFAULT_MARGIN_BPS}


@dataclass
class Gate:
    limits: dict
    pool: dict
    attempts: int = 0
    input: int = 0
    output: int = 0
    cost: D = D(0)
    pending: tuple | None = None
    currency_cap: D = CAP
    high_reasoning: bool = False
    binding: api.Binding = BINDING
    meter: object = None

    def reserve_packet(self, packet):
        if self.meter is None:
            return self.reserve(json.loads(packet["request"]), packet["estimated_input"])
        if packet.get("request_policy") != "high_reasoning_v1":
            raise api.StopStage("request_policy_changed")
        body = packet["request"].encode("utf-8")
        reading = self.meter.measure(self.binding, body, api.digest(body))
        return self.reserve_prepared(body, reading)

    def reserve_prepared(self, body, reading):
        if reading.get("request_sha256") != api.digest(body) or reading.get("request_bytes") != len(body):
            raise api.StopStage("final_request_digest_mismatch")
        if len(body) > 16 * 1024 * 1024:
            raise ArmLimit("request_body_too_large")
        estimate = InputEstimate.from_reading(reading)
        bounded = estimate.reserve(self.binding, lambda item, _: item.tariff, DEFAULT_MARGIN_BPS)
        request = json.loads(body)
        if request.get("max_tokens") != estimate.output_limit:
            raise api.StopStage("metered_output_changed")
        if any(tool.get("type", "custom") != "custom" for tool in request.get("tools", [])):
            raise api.StopStage("hosted_tool_not_authorized")
        return self._reserve(request, body, bounded.input_tokens)

    def reserve(self, request, estimate):
        body = api.wire(request)
        return self._reserve(request, body, max(estimate, len(body) + api.FRAMING_ALLOWANCE))

    def _reserve(self, request, body, inp):
        if self.pending is not None:
            raise api.StopStage("unknown_usage_reservation_held")
        thinking = "enabled" if self.high_reasoning else "disabled"
        if request.get("model") != self.binding.model or request.get("thinking") != {"type": thinking}:
            raise api.StopStage("binding_or_thinking_changed")
        if self.high_reasoning and request.get("output_config") != {"effort": "high"}:
            raise api.StopStage("reasoning_effort_changed")
        if request.get("stream") is not True:
            raise api.StopStage("stream_configuration_changed")
        out = api.counter(request.get("max_tokens"))
        if (self.attempts >= self.limits["steps"] or out is None
                or not 1 <= out <= self.limits["output_per_request"]):
            raise ArmLimit("per_request_or_attempt_cap")
        if self.input + inp > self.limits["input"] or self.output + out > self.limits["output"]:
            raise ArmLimit("directional_token_cap")
        tariff = self.binding.tariff
        reserve = (max(tariff[:3]) * inp + tariff[3] * out) / 1_000_000
        if self.pool["held_and_spent"] + reserve > self.currency_cap:
            raise api.StopStage("combined_currency_cap")
        self.pending = inp, out, reserve
        self.attempts += 1
        self.pool["held_and_spent"] += reserve
        return body, self.pending

    def settle(self, usage, *, rate=None):
        if usage is None:
            raise api.StopStage("missing_total_usage")
        inp, out, held = self.pending
        self.pending = None
        amount, source = usage.cost(rate or self.binding.tariff)
        self.pool["held_and_spent"] += amount - held
        self.input += usage.input
        self.output += usage.output
        self.cost += amount
        exceeds = (usage.input > inp or usage.output > out or amount > held
                   or self.input > self.limits["input"] or self.output > self.limits["output"]
                   or self.pool["held_and_spent"] > self.currency_cap)
        return amount, source, exceeds


def permitted_path(case_id, path):
    if not isinstance(path, str):
        return False
    parts = PurePosixPath(path).parts
    if not parts or path.startswith("/") or ".." in parts or any(p.lower() == ".git" for p in parts):
        return False
    if case_id == "C1":
        return path == "src/flask/blueprints.py" or (
            parts[0] == "tests" and path.endswith(".py")
        )
    return len(parts) >= 4 and parts[0] == "crates" and parts[1] in (
        "jiguang-cli", "jiguang-core", "jiguang-platform",
    ) and parts[2] in ("src", "tests") and path.endswith(".rs")


def resolved_model(binding, model, previous=None):
    if not isinstance(model, str) or not model:
        raise api.StopStage("missing_resolved_model")
    accepted = {binding.model}
    if binding.model == "deepseek-flash":
        accepted.add("deepseek-v4.1-flash-1017")
    observed = model.lower()
    if observed not in accepted or previous is not None and previous != observed:
        raise api.StopStage("resolved_model_changed")
    return observed


def check_response_scope(case_id, response, binding=BINDING):
    """Restrict addressable writes; Rust validates every call as one complete batch."""
    resolved_model(binding, response.model)
    if binding.responses:
        check_write_scope(case_id, responses_calls(response.output))
    else:
        check_write_scope(case_id, ((item.get("name"), item.get("input")) for item in response.output
                                   if item.get("type") == "tool_use"))


def responses_calls(items):
    for item in items:
        if item.get("type") != "function_call":
            continue
        try:
            arguments = json.loads(item.get("arguments", ""))
        except (TypeError, ValueError):
            # Malformed arguments are diagnosed by the production decoder.
            arguments = None
        yield item.get("name"), arguments


def check_write_scope(case_id, calls):
    for name, args in calls:
        if name in ("edit_lines", "edit_line_ranges"):
            # The external guard cannot resolve a version ID to an approved path.
            raise ScopeDenied("tool_write_without_addressable_scope")
        if not isinstance(args, dict):
            continue
        edits = args.get("edits")
        entries = edits if name == "apply_patch" and isinstance(edits, list) else []
        if name in ("create_file", "write_file", "edit_file"):
            entries = [args]
        # Missing or ill-typed paths are schema errors before any tool runs.
        paths = [entry.get("path") for entry in entries if isinstance(entry, dict)]
        if any(not permitted_path(case_id, path) for path in paths if isinstance(path, str)):
            raise ScopeDenied("tool_write_outside_frozen_source_scope")


def sandbox(root, driver, setup):
    # No child inherits a model key, and the parent is the only TLS sender.
    rules = ['(version 1) (allow default) (deny network*)',
             '(allow network* (local ip "localhost:*"))',
             '(allow network* (remote ip "localhost:*"))',
             f'(deny file-read-data file-write* (subpath {json.dumps(str(Path.home()))}))',
             f'(deny file-read-data file-write* (subpath {json.dumps(str(setup["private_root"]))}))',
             f'(allow file-read-data file-write* (subpath {json.dumps(str(root))}))']
    for path in (setup["toolchain"], setup["registry"], driver):
        rules.append(f'(allow file-read-data (subpath {json.dumps(str(path))}))')
    return ("/usr/bin/sandbox-exec", "-p", " ".join(rules), str(driver))


def environment(root, setup):
    # WorkspaceTools clears CARGO_HOME before spawning a registered command.
    # Both the direct judge and the agent must find the cache under the isolated HOME.
    cargo_home = root / ".cargo"
    cargo_home.mkdir(exist_ok=True)
    registry_link = cargo_home / "registry"
    if not registry_link.is_symlink():
        registry_link.symlink_to(setup["registry"], target_is_directory=True)
    # Cargo's registry lock lives in CARGO_HOME. The upstream archive and unpacked
    # dependencies remain read-only inside the candidate.
    return {
        "PATH": str(setup["toolchain"] / "bin")+":/usr/bin:/bin",
        "HOME": str(root), "TMPDIR": str(root), "CARGO_HOME": str(cargo_home),
        "CARGO_TARGET_DIR": str(root/"target"), "CARGO_NET_OFFLINE": "true",
        "PYTHONPYCACHEPREFIX": str(root/"pycache"), "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": "/dev/null",
    }


def terminal_usage(binding, receipt):
    raw = receipt.raw_usage
    if not receipt.terminal or not isinstance(raw, dict):
        return None
    fields = ("total_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")
    if any(raw.get(key) is not None and api.counter(raw[key]) is None for key in fields):
        return None
    details = raw.get("input_tokens_details")
    if details is not None and (
            not isinstance(details, dict)
            or any(details.get(key) is not None and api.counter(details[key]) is None
                   for key in ("cached_tokens", "cache_write_tokens"))):
        return None
    return api.usage_from(binding, raw)


@dataclass
class Arm:
    case_id: str
    name: str
    root: Path
    limits: dict
    gate: Gate
    deadline: float
    transport: object = api.send
    receipts: list = field(default_factory=list)
    events: list = field(default_factory=list)
    stop: str | None = None
    binding: api.Binding = BINDING
    resolved_model: str | None = None

    def exchange(self, packet):
        remaining = min(240, self.deadline-time.monotonic())
        if remaining <= 0:
            raise ArmLimit("wallclock_cap")
        if getattr(self.gate, "meter", None) is not None:
            body, (inp, out, reserve) = self.gate.reserve_packet(packet)
        else:
            body, (inp, out, reserve) = self.gate.reserve(
                json.loads(packet["request"]), packet["estimated_input"]
            )
        count = self.gate.attempts
        start = datetime.now(timezone.utc)
        currency = self.binding.currency.lower()
        row = {"attempt": count, "input_estimated": packet["estimated_input"], "request_bytes": len(body),
               "request_sha256": api.digest(body), "submitted_at":api.iso(start), "reserved_input":inp,
               "reserved_output":out, f"reserved_{currency}":str(reserve)}
        (self.root/f"request-{count:02d}.json").write_bytes(body)
        api.append_json(self.root/"provider-journal.jsonl", dict(row, kind="attempt_started"))
        response_path = self.root / f"response-{count:02d}.sse"
        receipt, http_status, elapsed = self.transport(self.binding, body, response_path, remaining)
        # message_start alone can report provisional usage before a stream dies.
        usage = terminal_usage(self.binding, receipt)
        row.update(http_status=http_status, elapsed_seconds=elapsed, model=receipt.model,
                   terminal=receipt.terminal, transport_error=receipt.error, stop_reason=receipt.stop,
                   request_id=receipt.request_id, response_id=receipt.response_id)
        self.receipts.append(row)
        try:
            if usage is not None:
                row.update(input_tokens=usage.input, output_tokens=usage.output,
                           cache_read_tokens=usage.read, cache_write_tokens=usage.write)
                # A different resolved model may have a different tariff. Keep the hold.
                self.resolved_model = resolved_model(self.binding, receipt.model, self.resolved_model)
            if getattr(self.gate, "meter", None) is not None:
                rate, tariff = api.tariff_for(self.binding, start, datetime.now(timezone.utc), usage)
                amount, source, exceeds = self.gate.settle(usage, rate=rate)
                row["tariff"] = tariff
                detail = receipt.raw_usage.get("output_tokens_details")
                if isinstance(detail, dict):
                    thinking = api.counter(detail.get("thinking_tokens", detail.get("reasoning_tokens")))
                    if thinking is not None and usage is not None and thinking <= usage.output:
                        row["thinking_tokens"] = thinking
            else:
                amount, source, exceeds = self.gate.settle(usage)
            row.update({f"fee_{currency}": str(amount), "fee_source": source})
            if exceeds:
                raise api.StopStage("reported_usage_exceeded_reservation")
            measured = {"input_tokens":usage.input,"output_tokens":usage.output}
            sse = None
            try:
                check_response_scope(self.case_id, receipt, self.binding)
                sse = response_path.read_bytes().decode("utf-8")
                protocol = "responses" if self.binding.responses else "messages"
                row["result"] = f"forwarded_to_{protocol}_decoder"
                error = None
            except ScopeDenied as exc:
                row["result"] = str(exc)
                error = {"kind":"permanent", "message":str(exc), "usage":measured}
            except ValueError as exc:
                row["result"] = api.checked_label(str(exc)) or type(exc).__name__
                error = {"kind":"invalid_output", "message":row["result"], "usage":measured}
            return {"sse" if self.binding.responses else "messages_sse":sse, "error":error, "usage":measured,
                    "cache_usage":{"read_tokens":usage.read,"written_tokens":usage.write}}
        except api.StopStage as exc:
            row["result"] = str(exc)
            raise
        finally:
            api.append_json(self.root/"provider-journal.jsonl", dict(row, kind="attempt_finished"))
            print(f"{self.case_id} {self.name} request={count} {row['result']} "
                  f"{row.get('input_tokens')}+{row.get('output_tokens')} "
                  f"{self.binding.currency} {row.get(f'fee_{currency}')}",
                  flush=True)


def drive(arm, driver, setup, driver_args=()):
    argv = (*sandbox(arm.root, driver, setup), str(arm.root), *driver_args)
    env = environment(arm.root, setup)
    report = None
    with (arm.root/"driver.stderr").open("wb") as err, subprocess.Popen(
        argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err, env=env,
    ) as child:
        try:
            with selectors.DefaultSelector() as selected:
                selected.register(child.stdout, selectors.EVENT_READ)
                pending = bytearray()
                while selected.select(max(0, arm.deadline+4-time.monotonic())):
                    block = os.read(child.stdout.fileno(), 65_536)
                    if not block:
                        break
                    pending.extend(block)
                    while (line := pending.find(b"\n")) >= 0:
                        packet = json.loads(pending[:line])
                        del pending[:line+1]
                        if "event" in packet:
                            event = packet["event"]
                            arm.events.append(event)
                            api.append_json(arm.root/"events.jsonl", event)
                        elif "report" in packet:
                            report = packet["report"]
                        else:
                            try:
                                reply = arm.exchange(packet)
                            except ArmLimit as exc:
                                arm.stop = str(exc)
                                reply = {"error":{"kind":"permanent","message":arm.stop}}
                            child.stdin.write(api.wire(reply)+b"\n")
                            child.stdin.flush()
            child.wait(timeout=4)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
    if report is None and arm.stop is None:
        arm.stop = "driver_stopped_without_report"
    return report, child.returncode


def event_metrics(events):
    turn = 0
    opened = {}
    first, writes, verifies, bad_checks, repeats = None, 0, 0, 0, 0
    seen = set()
    for event in events:
        if event["kind"] == "model_started":
            turn = event["attempt"]
        elif event["kind"] == "tool_started":
            i = event["intent"]
            opened[i["execution_id"]] = (turn, i)
        elif event["kind"] == "tool_finished":
            turn_at_tool, intent = opened.get(event["execution_id"], (turn,None))
            if not intent:
                continue
            result = event["result"]
            effect = intent["effect"]
            if isinstance(effect, dict) and effect.get("files") and result["status"] == "ok":
                writes += 1
                first = first if first is not None else turn_at_tool
                seen.clear()
            elif intent["call"]["tool"] == "verify":
                verifies += 1
                bad_checks += result["status"] != "ok"
            elif effect == "read_only" and result["status"] == "ok":
                identity = (api.wire(intent["call"]), api.digest(api.wire(result)))
                repeats += identity in seen
                seen.add(identity)
    return {"first_successful_write_turn":first, "writes":writes, "verification_tools":verifies,
            "failed_verification_tools":bad_checks, "duplicate_read_observations":repeats}


def initialize(root, source, fixture):
    root.mkdir(parents=True)
    judge.checkout(source, root/"repo")
    api.save_json(root/"case.json", fixture)


def run_case(case_id, limits, args, out, pool, config, report, *, currency_cap=CAP):
    setup = judge.setup_from(config)
    group = {"case": case_id, "arms":[]}
    report["cases"].append(group)
    source = Path(config["cases"][case_id]["source"])
    for name in limits["arms"]:
        arm_root = out / case_id / name
        fixture = dict(config["cases"][case_id]["fixture"], minimal=name=="minimal",
                       steps=limits["steps"], tools=limits["tools"], seconds=limits["seconds"],
                       tokens=limits["input"]+limits["output"], output_tokens=limits["output_per_request"])
        if args.approved_glm_profile_c:
            fixture["profile"] = name
        initialize(arm_root, source, fixture)
        started = time.monotonic()
        arm = Arm(case_id,name,arm_root,limits,Gate(limits,pool,currency_cap=currency_cap),started+limits["seconds"])
        row = {"arm":name,"requests":arm.receipts}
        group["arms"].append(row)
        try:
            candidate_report, exit_code = drive(arm,args.driver,setup)
            row.update(outcome=None if candidate_report is None else candidate_report["outcome"],
                       driver_exit=exit_code, stop=arm.stop)
        except api.StopStage as exc:
            row["stage_stop"] = str(exc)
            report["stage_stop"] = str(exc)
        finally:
            row.update(input_tokens=arm.gate.input,output_tokens=arm.gate.output,
                       cny=str(arm.gate.cost),held_cny=str(arm.gate.pending[2]) if arm.gate.pending else None,
                       requests_started=arm.gate.attempts, elapsed_seconds=round(time.monotonic()-started,2),
                       metrics=event_metrics(arm.events))
            patch = judge.capture_patch(arm_root/"repo",case_id)
            (arm_root/"candidate.patch").write_bytes(patch)
            row["patch_sha256"]=api.digest(patch)
            row["patch_bytes"]=len(patch)
            api.save_json(out/"summary.json",report)
        # The candidate child has exited before either hidden judge opens the patch.
        grading_root = judge.private_grading_root(config, case_id, name)
        row["independent"] = judge.grade(case_id, config, grading_root, patch)
        api.save_json(arm_root/"judge-location.json", {"path":str(grading_root)})
        row["complete_delivery"] = bool(row.get("outcome")=="completed" and row["independent"]["passed"])
        print(f"{case_id} {name}: outcome={row.get('outcome')} independent={row['independent']['passed']}",flush=True)
        api.save_json(out/"summary.json",report)
        if report["stage_stop"]:
            break


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    mode=parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--approved-only-glm-c",action="store_true")
    mode.add_argument("--approved-glm-profile-c",action="store_true")
    parser.add_argument("--output",required=True,type=Path)
    parser.add_argument("--freeze",required=True,type=Path)
    parser.add_argument("--driver",required=True,type=Path)
    args=parser.parse_args()
    args.driver=args.driver.resolve(strict=True)
    out=args.output.resolve()
    if out.parent!=FIXTURES.resolve() or not os.environ.get(BINDING.key_env):
        parser.error("a private new folder and GLM_API_KEY are required")
    os.umask(0o077)
    config=json.loads(args.freeze.read_bytes())
    judge.verify_frozen(config,args.driver)
    comparison = "profiles" if args.approved_glm_profile_c else "loops"
    if config.get("comparison", "loops") != comparison:
        parser.error("The frozen comparison mode differs from the authorized invocation.")
    cases = comparison_cases(args.approved_glm_profile_c)
    out.mkdir(mode=0o700,exist_ok=False)
    api.save_json(out/"manifest.json",{
        "stage":"C","comparison":comparison,"model":BINDING.model,"max_cny":str(CAP),"candidate_commit":api.FROZEN_COMMIT,
        "driver_sha256":api.digest(args.driver.read_bytes()),"freeze_sha256":api.digest(args.freeze.read_bytes()),
        "cases":cases,
    })
    pool={"held_and_spent":D(0)}
    report={"stage":"C","comparison":comparison,"model":BINDING.model,"stage_stop":None,"cases":[]}
    for case_id, limits in cases.items():
        run_case(case_id,limits,args,out,pool,config,report)
        report["accounted_cny"]=str(pool["held_and_spent"])
        api.save_json(out/"summary.json",report)
        if report["stage_stop"]:
            return 1
    return 0


if __name__=="__main__":
    raise SystemExit(main())
