#!/usr/bin/env python3
"""Run one bounded official sample per model against the frozen event pagination task."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from time import monotonic

sys.dont_write_bytecode = True
from replay import BENCH, prepare, regression
from ledger_metrics import observe

KEYS = {
    "openai": "OPENAI_API_KEY", "deepseek": "DEEPSEEK_API_KEY", "glm": "GLM_API_KEY",
}
MODELS = {
    "openai": ["--provider", "openai", "--model", "gpt-6.2-sol",
               "--profile", "openai-responses-v2"],
    "deepseek": ["--provider", "deepseek", "--model", "deepseek-flash", "--protocol", "messages",
                 "--thinking", "enabled", "--profile", "deepseek-flash-messages-v8"],
    "glm": ["--provider", "anthropic", "--model", "glm-5.4", "--protocol", "messages",
            "--endpoint", "https://open.bigmodel.cn/api/anthropic/v1/messages",
            "--api-key-env", "GLM_API_KEY", "--profile", "baseline",
            "--allow-command", '["ls","crates/jiguang-cli/tests"]'],
}
LIMITS = [
    "--max-runs", "1", "--max-steps", "32", "--max-tools", "46", "--max-tokens", "180000",
    "--max-input-bytes", "96000", "--max-output-tokens", "6000", "--timeout", "450",
    "--request-timeout", "80",
]


def run_case(provider, case, binary):
    prepare("events", case)
    workspace = case / "workspace"
    prefix = [binary, "--workspace", workspace, "--data-dir", case / "state"]
    criteria = json.loads((case / "criteria.json").read_text())
    criteria.append(regression("events", case))
    options = [field for check in criteria for field in ("--accept", json.dumps(check))]
    env = {name: value for name, value in os.environ.items()
           if not name.endswith("_API_KEY") or name == KEYS[provider]}
    start = monotonic()
    with (case / "run.log").open("x") as log:
        run = subprocess.run(
            [*prefix, "run", (case / "task.txt").read_text(), *options, *MODELS[provider], *LIMITS],
            cwd=workspace, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=485,
        )
    elapsed = round(monotonic() - start, 3)
    for name, args in (("status.json", ["--json"]), ("events.jsonl", ["--events"])):
        with (case / name).open("x") as out:
            subprocess.run([*prefix, "status", *args], stdout=out, check=True, timeout=30)
    with (case / "judge.log").open("x") as judge_log:
        result = subprocess.run(
            [sys.executable, str(BENCH / "grade.py"), "judge", "--case", str(case)],
            stdout=judge_log, stderr=subprocess.STDOUT, timeout=900,
        )
        assert result.returncode in (0, 1)
    events = [json.loads(row) for row in (case / "events.jsonl").read_text().splitlines()]
    regression_execs = {
        row["intent"]["execution_id"]: row["intent"]
        for row in events if row["kind"] == "tool_started"
        and row["intent"]["call"] == {"tool": "verify", "criterion_id": "regression"}
    }
    early = [
        {"seq": row["seq"], "status": row["result"]["status"],
         "runtime_dispatched": "replay" not in regression_execs[row["execution_id"]]}
        for row in events if row["kind"] == "tool_finished" and row["execution_id"] in regression_execs
    ]
    record = {
        "provider": provider, "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "model_argv": MODELS[provider], "budget_argv": LIMITS, "cli_exit": run.returncode,
        "run_seconds": elapsed, "ledger": observe(case / "events.jsonl"),
        "regression_attempts": early, "grade": json.loads((case / "grade.json").read_text()),
    }
    (case / "receipt.json").write_text(json.dumps(record, indent=2) + "\n")
    return record


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--glm-binary", type=Path, required=True)
    args = parser.parse_args()
    for name in KEYS.values():
        if not os.environ.get(name):
            parser.error(f"missing {name}")
    for binary in (args.binary, args.glm_binary):
        if not binary.is_file():
            parser.error(f"missing binary {binary}")
    args.out.mkdir(mode=0o700)
    with ThreadPoolExecutor(max_workers=len(MODELS)) as pool:
        futures = [
            pool.submit(run_case, provider, args.out.resolve() / provider,
                        (args.glm_binary if provider == "glm" else args.binary).resolve())
            for provider in MODELS
        ]
        print(json.dumps([future.result() for future in futures], indent=2))
