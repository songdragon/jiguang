#!/usr/bin/env python3
"""Prepare and run the two frozen tasks on one official-model candidate binary."""

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import os
import subprocess
import sys
from time import monotonic

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
EARLY = TASKS / "JG-0075-early-registered-regression" / "evidence"
sys.path.insert(0, str(EARLY))
from replay import BENCH, prepare, regression
from ledger_metrics import observe

SPEC = spec_from_file_location("registered_regression_live", EARLY / "live.py")
live = module_from_spec(SPEC)
SPEC.loader.exec_module(live)
KEYS, MODELS = live.KEYS, live.MODELS

MODELS_TO_TRY = ("openai", "deepseek", "glm")
SUBJECTS = ("events", "search")
CASE_KEYS = {f"{provider}-{task}": (provider, task)
             for provider in MODELS_TO_TRY for task in SUBJECTS}
DEFAULT_CASES = [name for name, (provider, _) in CASE_KEYS.items() if provider != "glm"]
PROFILES = {
    "deepseek": ("deepseek-flash-messages-v9", "deepseek-flash-messages-v10",
                 "deepseek-flash-messages-v11", "deepseek-flash-messages-v12",
                 "deepseek-flash-messages-v13", "deepseek-flash-messages-v19"),
    "openai": ("openai-responses-v3", "openai-responses-v4", "openai-responses-v5", "openai-responses-v9"),
    "glm": ("baseline",),
}
ORDER_CHECK = TASKS / "JG-0089-stable-regression-repair/evidence/check_order_regression.py"
BUDGET = {
    "max-runs": 1, "max-steps": 32, "max-tools": 46, "max-tokens": 64000,
    "max-input-bytes": 32000, "max-output-tokens": 6000, "timeout": 450, "request-timeout": 80,
}


def dump(path, record):
    path.write_text(json.dumps(record, ensure_ascii=False, indent=2) + "\n")


def git(repo, *args):
    return subprocess.check_output(["git", *args], cwd=repo, text=True, timeout=15).strip()


def check_desktop():
    directory = BENCH / "desktop-baseline"
    original = json.loads((directory / "manifest.json").read_text())
    for case in original["cases"]:
        for name, expected in case["files"].items():
            assert sha256((directory / case["directory"] / name).read_bytes()).hexdigest() == expected
    return original


def prepare_one(task, provider, directory):
    prepare(task, directory)
    task_info = json.loads((directory / "case.json").read_text())
    criteria = json.loads((directory / "criteria.json").read_text())
    check = regression(task, directory)
    if task == "events":
        check["argv"] = [sys.executable, "-I", str(ORDER_CHECK), "--case", str(directory)]
        check["requirement"] = "Pass the event pagination regression on ten fresh fixtures."
    criteria.append(check)
    path = check["after_write"]
    assert not (directory / "workspace" / path).exists()
    dump(directory / "registered-criteria.json", criteria)
    return {"case": directory.name, "task": task, "provider": provider, **task_info,
            "input_sha256": sha256((directory / "task.txt").read_bytes()).hexdigest(),
            "formatter": ["rustfmt", "--edition", "2024", "--config", "skip_children=true", path]}


def make_plan(out, binary, names, profiles, budget, review):
    baseline = check_desktop()
    out.mkdir(mode=0o700)
    cases = []
    for name in names:
        provider, task = CASE_KEYS[name]
        case = prepare_one(task, provider, out / name)
        if profile := profiles.get(provider):
            case["profile"] = profile
        case["model_args"] = model_arguments(provider, case.get("profile"))
        case["registered_criteria_sha256"] = sha256((out / name / "registered-criteria.json").read_bytes()).hexdigest()
        cases.append(case)
    assert all(case["commit"] == baseline["base_commit"] and case["tree"] == baseline["base_tree"]
               for case in cases)
    same_prompt = {item["case"]: item["independent_grade"]["prompt_sha256"] for item in baseline["cases"]}
    assert all(case["prompt_sha256"] == same_prompt[case["task"]] for case in cases)
    plan = {
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "configured_batch_token_cap": budget["max-tokens"] * len(cases),
        "budget": budget, "review_before_completion": review, "cases": cases, "desktop_cases": baseline["cases"],
    }
    dump(out / "manifest.json", plan)


def read_ledger(prefix, case, workspace):
    for artifact, flags in (("status.json", ["--json"]), ("events.jsonl", ["--events"])):
        with (case / artifact).open("x") as output:
            subprocess.run([*prefix, "status", *flags], cwd=workspace, stdout=output, check=True, timeout=30)
    rows = [json.loads(line) for line in (case / "events.jsonl").read_text().splitlines()]
    return rows, observe(case / "events.jsonl")


def trace_summary(rows):
    checks, requests = [], []
    for event in rows:
        match event["kind"]:
            case "model_started":
                requests.append({field: event[field] for field in ("seq", "input_bytes", "token_reservation")})
            case "model_finished":
                requests[-1].update(usage=event["usage"], error=event["error"])
            case "tool_finished":
                proof = event["result"].get("verification_evidence")
                if proof:
                    checks.append({"seq": event["seq"], "criterion_id": proof["criterion_id"],
                                   "exit_code": proof["exit_code"],
                                   "same_workspace": proof["before"] == proof["after"]})
    return requests, checks


def model_arguments(provider, profile):
    args = MODELS[provider].copy()
    if provider == "glm":
        other_command = args.index("--allow-command")
        del args[other_command:other_command + 2]
    if profile:
        assert profile in PROFILES[provider]
        args[args.index("--profile") + 1] = profile
    return args


def run_one(settings, case, binary, budget, review=False):
    workspace = case / "workspace"
    assert git(workspace, "rev-parse", "HEAD^{tree}") == settings["tree"]
    assert not git(workspace, "status", "--porcelain")
    task = (case / "task.txt").read_bytes()
    assert sha256(task).hexdigest() == settings["input_sha256"]
    provider = settings["provider"]
    criteria = (case / "registered-criteria.json").read_bytes()
    if expected := settings.get("registered_criteria_sha256"):
        assert sha256(criteria).hexdigest() == expected
    options = [item for check in json.loads(criteria)
               for item in ("--accept", json.dumps(check))]
    caps = [item for key, value in budget.items() for item in (f"--{key}", str(value))]
    prefix = [binary, "--workspace", workspace, "--data-dir", case / "state"]
    model_options = model_arguments(provider, settings.get("profile"))
    assert settings.get("model_args", model_options) == model_options
    args = [*prefix, "run", task.decode(), *model_options, *options, *caps,
            "--format-on-closeout", "format", "--allow-command", json.dumps(settings["formatter"])]
    if review:
        args.append("--review-before-completion")
    env = {key: value for key, value in os.environ.items()
           if not key.endswith("_API_KEY") or key == KEYS[provider]}
    started = monotonic()
    with (case / "run.log").open("x") as output:
        run = subprocess.run(args, cwd=workspace, env=env, stdout=output,
                             stderr=subprocess.STDOUT, timeout=budget["timeout"] + 35)
    elapsed = round(monotonic() - started, 3)
    rows, ledger = read_ledger(prefix, case, workspace)
    requests, checks = trace_summary(rows)
    with (case / "judge.log").open("x") as output:
        judged = subprocess.run([sys.executable, "-I", BENCH / "grade.py", "judge", "--case", case],
                                stdout=output, stderr=subprocess.STDOUT, timeout=840)
    assert judged.returncode in (0, 1)
    grade = json.loads((case / "grade.json").read_text())
    assert grade["task"] == settings["task"] and grade["prompt_sha256"] == settings["prompt_sha256"]
    report = {"case": settings["case"], "provider": provider, "binding": ledger["binding"],
              "subject": settings["task"], "cli_exit": run.returncode, "run_seconds": elapsed,
              "ledger": ledger, "requests": requests, "checks": checks, "grade": grade,
              "patch_bytes": (case / "candidate.diff").stat().st_size}
    dump(case / "receipt.json", report)
    return report


def run(out, binary):
    plan = json.loads((out / "manifest.json").read_text())
    assert plan["binary_sha256"] == sha256(binary.read_bytes()).hexdigest()
    assert plan["desktop_cases"] == check_desktop()["cases"]
    cases = plan["cases"]
    assert cases and len({item["case"] for item in cases}) == len(cases)
    budget = plan["budget"]
    cap = budget["max-tokens"]
    assert 0 < cap <= BUDGET["max-tokens"] and budget == BUDGET | {"max-tokens": cap}
    assert plan["configured_batch_token_cap"] == len(cases) * cap
    assert all(CASE_KEYS[item["case"]] == (item["provider"], item["task"]) for item in cases)
    providers = {item["provider"] for item in cases}
    missing = [KEYS[provider] for provider in sorted(providers) if not os.environ.get(KEYS[provider])]
    if missing:
        raise SystemExit(f"Missing credentials: {', '.join(missing)}")
    results, errors = [], {}
    with ThreadPoolExecutor(max_workers=len(cases)) as pool:
        futures = {pool.submit(run_one, case, out / case["case"], binary, budget,
                               plan.get("review_before_completion", False)): case["case"]
                   for case in plan["cases"]}
        for future in as_completed(futures):
            name = futures[future]
            try:
                results.append(future.result())
            except Exception as error:
                errors[name] = str(error)
            print(f"{name} recorded", flush=True)
    results.sort(key=lambda result: result["case"])
    dump(out / "matrix.json", {"cases": results, "errors": errors})
    if errors:
        raise SystemExit("One or more matrix cases produced no score. Inspect matrix.json and the case logs.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("prepare", "official"))
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--case", dest="cases", action="append", choices=tuple(CASE_KEYS),
                        help="Prepare only the named cases. The default prepares all four.")
    parser.add_argument("--flash-profile", choices=PROFILES["deepseek"],
                        help="Seal a Flash profile override during preparation.")
    parser.add_argument("--openai-profile", choices=PROFILES["openai"],
                        help="Seal an OpenAI profile override during preparation.")
    parser.add_argument("--case-token-cap", type=int, help="Seal a shared per-case token cap during preparation.")
    parser.add_argument("--with-review", action="store_true", help="Require contract review in every case.")
    args = parser.parse_args()
    if args.mode == "prepare":
        names = args.cases or DEFAULT_CASES
        if len(set(names)) != len(names):
            parser.error("case names must be unique")
        profiles = {"deepseek": args.flash_profile, "openai": args.openai_profile}
        active_providers = {CASE_KEYS[name][0] for name in names}
        if any(profile and provider not in active_providers for provider, profile in profiles.items()):
            parser.error("A profile override requires a case for its provider")
        cap = BUDGET["max-tokens"] if args.case_token_cap is None else args.case_token_cap
        if not 0 < cap <= BUDGET["max-tokens"]:
            parser.error("The per-case token cap must be between 1 and the existing matrix maximum.")
        make_plan(args.out.resolve(), args.binary.resolve(), names, profiles, BUDGET | {"max-tokens": cap}, args.with_review)
    else:
        if args.cases or args.flash_profile or args.openai_profile or args.case_token_cap is not None or args.with_review:
            parser.error("official mode uses the cases and profiles sealed by prepare")
        run(args.out.resolve(), args.binary.resolve())
