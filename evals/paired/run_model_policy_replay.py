"""Exercise Messages thinking, source edits, and replay through the real Rust loop."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import time

import phase_a as api
import phase_c as phase
from replay_stage_c import reply_for_sse, synthetic_sse
from run_messages_reasoning import BINDINGS
from shadow_meter import RustRequestMeter
from shared import OFFLINE, command, file_hash, write_json


SOURCE = "crates/jiguang-core/src/lib.rs"
OLD = "input <= input_left || output <= output_left"
NEW = "input <= input_left && output <= output_left"
CRITERIA = {"id": "admission", "requirement": "Both directions must fit.", "argv": [
    "cargo", "test", "--locked", "--offline", "public_admission",
]}
CAPS = {"CNY": api.D("2"), "USD": api.D("0.10")}
LIMITS = dict(input=75_000, output=72_000, output_per_request=32_768,
              steps=8, tools=16, seconds=360)


def initialize(arm, binding):
    workspace = arm / "repo"
    path = workspace / SOURCE
    path.parent.mkdir(mode=0o700, parents=True)
    text = ("pub fn admit(input: u64, output: u64, input_left: u64, output_left: u64) -> bool {\n"
            f"    {OLD}\n"
            "}\n\n#[test]\nfn public_admission() {\n"
            "    assert!(admit(4, 4, 4, 4));\n    assert!(!admit(5, 4, 4, 4));\n}\n")
    path.write_text(text)
    (workspace / "Cargo.toml").write_text(
        '[package]\nname="admission-fixture"\nversion="0.0.0"\nedition="2021"\n'
        f'[lib]\npath="{SOURCE}"\n[workspace]\n'
    )
    (workspace / ".gitignore").write_text("/target/\n")
    for args in (("cargo", "generate-lockfile", "--offline"), ("git", "init", "-q"),
                 ("git", "add", "."), ("git", "-c", "user.name=Fixture", "-c",
                                       "user.email=fixture@example.invalid", "commit", "-qm", "Freeze")):
        command(args, workspace, prefix=OFFLINE)
    task = {"id": "admission", "revision": 1,
            "goal": f"Fix the tracked Rust admission function in {SOURCE}. A request "
                    "fits only if each direction fits its own remaining allowance. Equality is allowed. "
                    "Read the file, make the smallest change using its SHA, and run the registered "
                    "admission check before completing.",
            "constraints": [f"Only {SOURCE} may change. Keep the public tests and function signature."],
            "acceptance_criteria": [CRITERIA], "allowed_commands": []}
    write_json(arm / "case.json", {
        "task": task, "model": binding.model, "grants": [], "minimal": False,
        "profile": "baseline-v1", "coding_requests": True, "write_paths": [SOURCE],
        "steps": LIMITS["steps"], "tools": LIMITS["tools"], "seconds": LIMITS["seconds"],
        "tokens": LIMITS["input"] + LIMITS["output"], "output_tokens": LIMITS["output_per_request"],
    })
    return workspace, api.digest(text.encode())


def fake(initial_sha):
    script = iter([
        ("read_file", {"path": SOURCE, "start_line": None, "end_line": None}),
        ("apply_patch", {"edits": [{"path": SOURCE, "expected_sha256": initial_sha, "old": OLD, "new": NEW}]}),
        ("verify", {"criterion_id": "admission"}),
        (None, None),
    ])

    def send(binding, body, dest, _remaining):
        name, arguments = next(script, (None, None))
        if name != "read_file":
            assert replay_seen([body]), "No signed thinking and tool result were carried back."
        blocks = [{"type": "thinking", "thinking": "Fixture", "signature": "fixture-signature"}]
        if name is not None:
            blocks.append({"type": "tool_use", "id": f"test-{name}", "name": name, "input": arguments})
        else:
            blocks.append({"type": "text", "text": '{"outcome":"finish","message":"The admission check passed."}'})
        return reply_for_sse(binding, dest, synthetic_sse(blocks, binding=binding))

    return send


def replay_seen(bodies):
    for body in bodies:
        messages = json.loads(body)["messages"]
        for assistant, results in zip(messages, messages[1:]):
            if assistant["role"] != "assistant" or results["role"] != "user":
                continue
            calls = {item["id"] for item in assistant["content"] if item["type"] == "tool_use"}
            paired = {item["tool_use_id"] for item in results["content"] if item["type"] == "tool_result"}
            signed = any(item["type"] == "thinking" and item.get("signature") for item in assistant["content"])
            if calls and calls == paired and signed:
                return True
    return False


def independent(arm, workspace, toolchain):
    changed = command(["git", "diff", "--name-only"], workspace, prefix=OFFLINE).stdout.decode().splitlines()
    if changed != [SOURCE]:
        return False
    source = (workspace / SOURCE).read_text()
    test = arm / "independent.rs"
    test.write_text(source + """
#[test]
fn independent_grid() {
    for il in [0, 1, 8, u64::MAX] {
        for ol in [0, 1, 8, u64::MAX] {
            for i in [0, 1, 9, u64::MAX] {
                for o in [0, 1, 9, u64::MAX] {
                    assert_eq!(admit(i, o, il, ol), i <= il && o <= ol);
                }
            }
        }
    }
}
""")
    binary = arm / "independent-test"
    build = command([str(toolchain / "bin/rustc"), "--test", str(test), "-o", str(binary)],
                    arm, prefix=OFFLINE, check=False, log=arm / "independent-build.log")
    return build.returncode == 0 and command(
        [str(binary), "independent_grid"], arm, prefix=OFFLINE, check=False,
        log=arm / "independent-test.log",
    ).returncode == 0


def run(root, driver, meter, binding, live):
    root.mkdir(mode=0o700)
    workspace, initial = initialize(root, binding)
    toolchain = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    registry = Path(os.environ.get("CARGO_HOME", str(Path.home() / ".cargo"))) / "registry"
    setup = {"toolchain": toolchain, "registry": registry,
             "private_root": Path(__file__).resolve().parent / ".private-v1"}
    gate = phase.Gate(LIMITS, {"held_and_spent": api.D(0)}, currency_cap=CAPS[binding.currency],
                      binding=binding, high_reasoning=True, meter=meter)
    arm = phase.Arm("C2", "admission", root, LIMITS, gate, time.monotonic() + LIMITS["seconds"],
                    api.send if live else fake(initial), binding=binding)
    result = {"model": binding.model, "mode": "live" if live else "offline",
              "driver_sha256": file_hash(driver), "meter_sha256": meter.sha256}
    try:
        report, exit_code = phase.drive(arm, driver, setup, ("--scoped-pair",))
        result.update(outcome=report["outcome"] if report else None, driver_exit=exit_code,
                      stop=arm.stop)
    except (api.StopStage, ValueError, subprocess.SubprocessError) as error:
        result.update(outcome=None, stop=str(error))
    checks = phase.event_metrics(arm.events)
    signed_tools = replay_seen(path.read_bytes() for path in sorted(root.glob("request-*.json")))
    result.update(independent_passed=independent(root, workspace, toolchain),
                  signed_tools_carried_back=signed_tools, metrics=checks,
                  fee=str(gate.cost), currency=binding.currency, requests=arm.receipts,
                  requests_started=gate.attempts, held=str(gate.pending[2]) if gate.pending else None)
    result["passed"] = (result["outcome"] == "completed" and result["independent_passed"]
                        and signed_tools and checks["writes"] == 1 and checks["verification_tools"] > 0
                        and gate.pending is None)
    write_json(root / "result.json", result)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for path in ("output", "driver", "meter"):
        parser.add_argument(f"--{path}", type=Path, required=True)
    parser.add_argument("--model", choices=BINDINGS, required=True)
    parser.add_argument("--live", action="store_true")
    args = parser.parse_args()
    os.umask(0o077)
    binding = BINDINGS[args.model]
    if args.live and not os.environ.get(binding.key_env):
        raise ValueError("missing_model_credential")
    driver = args.driver.resolve(strict=True)
    meter = RustRequestMeter(args.meter, file_hash(args.meter))
    result = run(args.output.resolve(), driver, meter, binding, args.live)
    print(json.dumps({key: value for key, value in result.items() if key != "requests"}, sort_keys=True))
    return int(not result["passed"])


if __name__ == "__main__":
    raise SystemExit(main())
