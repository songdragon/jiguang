#!/usr/bin/env python3
"""Continue each independently frozen pagination patch from a verified checkpoint."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PRIOR = TASKS / "JG-0075-early-registered-regression" / "evidence"
sys.path.insert(0, str(PRIOR))
from replay import BENCH, prepare, regression, turn
from ledger_metrics import observe

live_spec = spec_from_file_location("registered_regression_live", PRIOR / "live.py")
live = module_from_spec(live_spec)
live_spec.loader.exec_module(live)
KEYS, MODELS = live.KEYS, live.MODELS

PATCHES = TASKS / "JG-0077-delivery-tool-budget" / "evidence"
BUDGET = {"deepseek": 5964, "openai": 15000, "glm": 32000}


def run_case(provider, case, binary, seed_only, focused_closeout, fixture_reference, backtrace,
             flash_streams, format_closeout):
    prepare("events", case)
    workspace = case / "workspace"
    patch = PATCHES / f"{provider}-events.diff"
    subprocess.run(["git", "apply", str(patch)], cwd=workspace, check=True)
    checks = json.loads((case / "criteria.json").read_text())
    check = regression("events", case)
    if backtrace:
        check["argv"] = ["env", "RUST_BACKTRACE=1", *check["argv"]]
    if flash_streams:
        verifier = TASKS / "JG-0086-format-in-run/evidence/verify_flash_fixture.py"
        check["argv"] = [sys.executable, "-I", str(verifier), "--case", str(case)]
    checks.append(check)
    trigger = workspace / check["after_write"]
    goals = [field for check in checks for field in ("--accept", json.dumps(check))]
    prefix = [binary, "--workspace", workspace, "--data-dir", case / "state"]
    actions = [turn("verify", criterion_id="behavior")]
    if provider == "deepseek":
        contents = trigger.read_text()
        trigger.unlink()
        actions.append(turn("write_file", path=check["after_write"], contents=contents,
                            expected_sha256=None))
        if focused_closeout:
            actions.append(turn("read_file", path="crates/jiguang-cli/src/render.rs",
                                start_line=40, end_line=45))
        if fixture_reference:
            actions.append(turn("read_file", path="crates/jiguang-core/src/event.rs",
                                start_line=15, end_line=28))
    else:
        path = "crates/jiguang-platform/src/storage/sqlite.rs"
        previous = subprocess.check_output(["git", "show", f"HEAD:{path}"], cwd=workspace)
        changed = (workspace / path).read_text()
        (workspace / path).write_bytes(previous)
        actions.insert(0, turn("write_file", path=path, contents=changed,
                               expected_sha256=hashlib.sha256(previous).hexdigest()))
        if provider == "openai" or focused_closeout:
            start, end = (50, 70) if fixture_reference else (1, 42)
            actions.append(turn("read_file", path="crates/jiguang-cli/tests/smoke.rs",
                                start_line=start, end_line=end))
    actions.append({"action": "needs_input", "message": "Checkpoint seeded."})
    fake = case / "seed.json"
    fake.write_text(json.dumps(actions))
    limited_env = {key: value for key, value in os.environ.items()
                   if not key.endswith("_API_KEY") or key == KEYS[provider]}
    with (case / "seed.log").open("x") as f:
        seeded = subprocess.run(
            [*prefix, "run", (case / "task.txt").read_text(), *goals, "--fake-script", fake],
            cwd=workspace, env=limited_env, stdout=f, stderr=subprocess.STDOUT, timeout=240,
        )
    assert seeded.returncode == 1, seeded.returncode
    seeded_status = json.loads(subprocess.check_output([*prefix, "status", "--json"], text=True))
    assert seeded_status["outcome"] == "needs_input", seeded_status
    if provider == "deepseek":
        assert trigger.read_text() == contents
        assert any(c["criterion_id"] == "regression" and c["reason"] == "failed"
                   for c in seeded_status["report"]["missing_checks"]), seeded_status
    else:
        assert not trigger.exists()
        assert "behavior" in {c["criterion_id"] for c in seeded_status["report"]["verified_checks"]}
    if seed_only:
        return {"provider": provider, "status": "seeded"}
    steering = (
        "Finish the named CLI integration regression and final registered checks. "
        "Production paging is present. Use the persisted event ledger to check the generated runs "
        "and their order. Preserve the required behavior and strict engineering checks. "
        "The verification scripts may be external; invoke verify by criterion ID."
    )
    budget = 15000 if focused_closeout and provider == "glm" else BUDGET[provider]
    limits = ["--max-tokens", str(budget), "--max-runs", "1", "--max-steps", "12",
              "--max-tools", "16", "--max-output-tokens", "6000", "--timeout", "240"]
    if format_closeout:
        rustfmt = ["rustfmt", "--edition", "2024", "--config", "skip_children=true", check["after_write"]]
        authorization = ["--format-on-closeout", "format", "--allow-command", json.dumps(rustfmt)]
    else:
        authorization = ["--allow-command", '["cargo","fmt","--all"]']
    with (case / "resume.log").open("x") as f:
        resumed = subprocess.run(
            [*prefix, "resume", "--input", steering, *MODELS[provider], *limits, *authorization],
            cwd=workspace, env=limited_env, stdout=f, stderr=subprocess.STDOUT, timeout=255,
        )
    full = subprocess.check_output([*prefix, "status", "--events"], text=True)
    (case / "events.jsonl").write_text(full)
    events = [json.loads(row) for row in full.splitlines()]
    run = [item for item in events if item["kind"] == "run_started"][-1]["run"]["id"]
    with (case / "judge.log").open("x") as f:
        judged = subprocess.run([sys.executable, str(BENCH / "grade.py"), "judge", "--case", case],
                                stdout=f, stderr=subprocess.STDOUT, timeout=840)
    assert judged.returncode in (0, 1), judged.returncode
    runs = observe(case / "events.jsonl", run)
    requests = [e for e in events if e["kind"] == "model_started" and e.get("run_id") == run]
    result = {
        "provider": provider, "max_tokens": budget,
        "engine_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "starting_patch_sha256": hashlib.sha256(patch.read_bytes()).hexdigest(),
        "resume_exit": resumed.returncode, "ledger": runs,
        "first_request_bytes": requests[0]["input_bytes"] if requests else None,
        "fixture_reference": fixture_reference,
        "fixture_backtrace": backtrace,
        "flash_streams": flash_streams,
        "format_closeout": format_closeout,
        "grading": json.loads((case / "grade.json").read_text()),
    }
    (case / "receipt.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--glm-binary", type=Path)
    parser.add_argument("--provider", choices=tuple(MODELS), action="append")
    parser.add_argument("--seed-only", action="store_true")
    parser.add_argument("--focused-closeout", action="store_true",
                        help="Seed one additional exact reference for focused delivery.")
    parser.add_argument("--fixture-reference", action="store_true",
                        help="Use existing CLI invocation and event-schema excerpts.")
    parser.add_argument("--fixture-backtrace", action="store_true",
                        help="Capture Rust backtraces in the registered regression check.")
    parser.add_argument("--flash-streams", action="store_true",
                        help="Record stream and persisted run evidence for the Flash case.")
    parser.add_argument("--format-closeout", action="store_true",
                        help="Authorize same-run single-file Rustfmt after a focused edit.")
    args = parser.parse_args()
    if args.fixture_reference and not args.focused_closeout:
        parser.error("--fixture-reference requires --focused-closeout.")
    providers = args.provider or list(MODELS)
    if args.flash_streams and providers != ["deepseek"]:
        parser.error("--flash-streams requires --provider deepseek.")
    if not args.seed_only:
        if "glm" in providers and not args.glm_binary:
            parser.error("Provide the isolated GLM build.")
        for provider in providers:
            if not os.environ.get(KEYS[provider]):
                parser.error(f"Missing {KEYS[provider]}")
    args.out.mkdir(mode=0o700)
    with ThreadPoolExecutor(max_workers=len(providers)) as pool:
        futures = [pool.submit(run_case, name, args.out.resolve() / name,
                               (args.glm_binary or args.binary if name == "glm" else args.binary).resolve(),
                               args.seed_only, args.focused_closeout, args.fixture_reference,
                               args.fixture_backtrace, args.flash_streams, args.format_closeout)
                   for name in providers]
        print(json.dumps([f.result() for f in futures], indent=2))
