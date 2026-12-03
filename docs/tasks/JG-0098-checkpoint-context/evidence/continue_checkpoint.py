#!/usr/bin/env python3
"""Resume a frozen checkpoint in its original isolated checkout and grade its patch."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
BENCH = TASKS / "JG-0073-blind-self-development/evidence"
sys.path.insert(0, str(TASKS / "JG-0091-clean-tree-matrix/evidence"))
from run_matrix import check_desktop, dump, observe, trace_summary

sys.path.insert(0, str(BENCH))
from grade import migration

POLICIES = {
    "gpt-search": ("openai-responses-v5", "openai-responses-v6", "gpt-6.2-sol",
                   "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 16000, "search"),
    "flash-events": ("deepseek-flash-messages-v13", "deepseek-flash-messages-v14", "deepseek-flash",
                     "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 24000, "events"),
    "flash-edit": ("deepseek-flash-messages-v14", "deepseek-flash-messages-v15", "deepseek-flash",
                   "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 24000, "events"),
    "flash-named": ("deepseek-flash-messages-v15", "deepseek-flash-messages-v16", "deepseek-flash",
                   "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 24000, "events"),
    "gpt-fixture": ("openai-responses-v6", "openai-responses-v7", "gpt-6.2-sol",
                    "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 18000, "search"),
    "flash-unseen": ("deepseek-flash-messages-v16", "deepseek-flash-messages-v17", "deepseek-flash",
                     "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 28000, "events"),
    "gpt-evidence": ("openai-responses-v7", "openai-responses-v8", "gpt-6.2-sol",
                      "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 18000, "search"),
    "gpt-metered": ("openai-responses-v8", "openai-responses-v8", "gpt-6.2-sol",
                     "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 26000, "search"),
    "flash-visible": ("deepseek-flash-messages-v17", "deepseek-flash-messages-v18", "deepseek-flash",
                      "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 28000, "events"),
    "flash-pattern": ("deepseek-flash-messages-v18", "deepseek-flash-messages-v19", "deepseek-flash",
                      "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 28000, "events"),
    "gpt-large-regression": ("openai-responses-v8", "openai-responses-v9", "gpt-6.2-sol",
                              "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 26000, "search"),
    "flash-arity": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                    "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 18000, "events"),
    "gpt-panic": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                  "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 23000, "search"),
    "gpt-panic-finish": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                         "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 16271, "search"),
    "gpt-contract-review": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                            "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 24000, "search"),
    "flash-contract-review": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                              "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 30000, "events"),
    "gpt-review-retained": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                            "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 19120, "search"),
    "gpt-review-bounded": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                            "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 15064, "search"),
    "gpt-review-action": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                           "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 8157, "search"),
    "gpt-changed-hunk": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                         "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 11000, "search"),
    "flash-missing-method": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                             "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 13200, "events"),
    "flash-argument-type": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                            "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 12100, "events"),
    "gpt-review-closeout": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                            "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 6549, "search"),
    "flash-behavior-edit": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                            "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 14000, "events"),
    "gpt-metered-closeout": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                             "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 4763, "search"),
    "flash-filter-repair": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                             "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 12000, "events"),
    "gpt-repeated-closeout": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                              "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 3059, "search"),
    "gpt-context-closeout": ("openai-responses-v9", "openai-responses-v9", "gpt-6.2-sol",
                             "https://api.openai.com/v1/responses", "OPENAI_API_KEY", 8200, "search"),
    "flash-regression-create": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                                 "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 12000, "events"),
    "flash-regression-build": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                                "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 12000, "events"),
    "flash-regression-fixture": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                                  "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 10500, "events"),
    "flash-cli-fixture": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                           "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 10000, "events"),
    "flash-quality-pair": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                            "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 11000, "events"),
    "flash-fixture-lifecycle": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                                "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 14000, "events"),
    "flash-cli-invocation": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                              "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 19000, "events"),
    "flash-fake-fixture": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                           "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 12800, "events"),
    "flash-reasoned-fixture": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                               "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 15000, "events"),
    "flash-resume-fixture-rejection": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                                       "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 14000, "events"),
    "flash-fixture-function": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                               "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 9000, "events"),
    "flash-fixture-terminal": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                               "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 7600, "events"),
    "flash-final-format": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                           "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 6200, "events"),
    "flash-exact-format": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                           "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 5900, "events"),
    "flash-regression-contract": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                                  "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 26000, "events"),
    "flash-regression-assertion": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                                   "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 9400, "events"),
    "flash-isolation-review-repair": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                                      "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 14000, "events"),
    "flash-isolation-counterexample": ("deepseek-flash-messages-v19", "deepseek-flash-messages-v19", "deepseek-flash",
                                        "https://api.deepseek.com/anthropic/v1/messages", "DEEPSEEK_API_KEY", 12000, "events"),
}


def load(path):
    return json.loads(path.read_bytes())


def run(args, case):
    previous_profile, profile, model, endpoint, key, cap, subject = POLICIES[args.case]
    original = load(args.checkpoint / "status.json")
    prior = original["run"]
    assert prior["profile"] == previous_profile
    assert (prior["model"]["model"], prior["model"]["endpoint"]) == (model, endpoint)
    assert load(case / "case.json")["task"] == subject
    paths, patch = migration.paths_and_patch(args.workspace)
    assert patch.encode() == (case / "candidate.diff").read_bytes()
    assert os.environ.get(key)
    args.out.mkdir(mode=0o700)
    shutil.copytree(args.workspace, args.out / "workspace-before", symlinks=True)
    shutil.copytree(args.checkpoint / "state", args.out / "state")
    env = {name: value for name, value in os.environ.items()
           if not name.endswith("_API_KEY") or name == key}
    prefix = [args.binary, "--workspace", args.workspace, "--data-dir", args.out / "state"]
    before = json.loads(subprocess.check_output([*prefix, "status", "--json"], env=env))
    assert before["run"]["id"] == prior["id"]
    assert before["report"] == original["report"]
    target = f"crates/jiguang-cli/tests/{'search_preview' if subject == 'search' else 'event_pages'}.rs"
    formatter = ["rustfmt", "--edition", "2024", "--config", "skip_children=true", target]
    settings = ["--profile", profile, "--max-tokens", str(cap), "--max-input-bytes", "32000",
                "--max-output-tokens", str(args.output_tokens), "--max-tools", "18", "--max-steps", str(args.steps),
                "--max-runs", "1", "--timeout", str(args.timeout), "--request-timeout", "70",
                "--format-on-closeout", prior["format_on_closeout"],
                "--allow-command", json.dumps(formatter)]
    if prior.get("review_before_completion") or args.case in {"gpt-contract-review", "flash-contract-review"}:
        settings.append("--review-before-completion")
    if args.steering_file:
        settings.extend(["--input", args.steering_file.read_text()])
    dump(args.out / "manifest.json", {
        "binary_sha256": sha256(args.binary.read_bytes()).hexdigest(),
        "subject": subject, "start_run": prior["id"], "start_paths": paths,
        "start_patch_sha256": sha256(patch.encode()).hexdigest(),
        "prior_outcome": original["report"]["outcome"],
        "prior_run_tokens": original["report"]["known_tokens"],
        "prior_cumulative_tokens": sum(
            row["report"]["known_tokens"] for line in
            (args.checkpoint / "events.jsonl").read_text().splitlines()
            if (row := json.loads(line))["kind"] == "run_settled"
        ),
        "provider": prior["model"], "settings": settings,
    })
    with (args.out / "run.log").open("x") as log:
        result = subprocess.run([*prefix, "resume", *settings], cwd=args.workspace, env=env,
                                stdout=log, stderr=subprocess.STDOUT, timeout=args.timeout + 35)
    for file, flag in (("status.json", "--json"), ("events.jsonl", "--events")):
        with (args.out / file).open("x") as output:
            subprocess.run([*prefix, "status", flag], env=env, stdout=output,
                           check=True, timeout=30)
    return result.returncode


def grade(args, case, cli_exit):
    original = load(args.checkpoint / "status.json")
    after = load(args.out / "status.json")
    manifest = load(args.out / "manifest.json")
    assert after["run"]["resumed_from"] == original["run"]["id"] == manifest["start_run"]
    assert after["task"] == original["task"]
    run_id = after["run"]["id"]
    events = args.out / "events.jsonl"
    rows = [row for line in events.read_text().splitlines()
            if (row := json.loads(line)).get("run_id") == run_id]
    requests, checks = trace_summary(rows)
    review_requests = {event["seq"] for event in rows if event.get("contract_review", False)}
    for request in requests:
        if request["seq"] in review_requests:
            request["contract_review"] = True
    judge = args.out / "judge"
    judge.mkdir()
    shutil.copytree(args.workspace, judge / "workspace", symlinks=True)
    shutil.copyfile(case / "case.json", judge / "case.json")
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    with (args.out / "judge.log").open("x") as log:
        result = subprocess.run([sys.executable, BENCH / "grade.py", "judge", "--case", judge],
                                env=env, stdout=log, stderr=subprocess.STDOUT, timeout=840)
    assert result.returncode in (0, 1)
    report = {"cli_exit": cli_exit, "ledger": observe(events, run_id), "requests": requests,
              "checks": checks, "grade": load(judge / "grade.json"),
              "cumulative_known_tokens": manifest["prior_cumulative_tokens"]
              + after["report"]["known_tokens"]}
    dump(args.out / "receipt.json", report)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=POLICIES, required=True)
    for name in ("checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--binary", type=lambda value: Path(value).resolve())
    parser.add_argument("--steps", type=int, default=10, choices=range(1, 11))
    parser.add_argument("--output-tokens", type=int, default=6000)
    parser.add_argument("--timeout", type=int, default=300)
    parser.add_argument("--steering-file", type=Path,
                        help="Record explicit review feedback separately from the original task.")
    parser.add_argument("--settled", action="store_true",
                        help="Score an existing checkpoint output without a model call.")
    args = parser.parse_args()
    check_desktop()
    case = args.checkpoint if args.case == "flash-events" else args.checkpoint / "judge"
    if not args.settled and not args.binary:
        parser.error("Live continuation requires --binary")
    grade(args, case, None if args.settled else run(args, case))
