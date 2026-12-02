#!/usr/bin/env python3
"""Run the real CLI against an official model using small synthetic Git repositories."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path


CASES = {
    "age-boundary": (
        "Fix the age boundary so 18 counts as an adult.",
        {"app.py": "def adult(age): return age > 18\n"},
        False,
    ),
    "boundary-regression": (
        "Reproduce the reported boundary bug with the configured behavior check before editing. "
        "Then make allowed(age) accept ages up to and including 7, and run the check again.",
        {"app.py": "def allowed(age): return age < 7\n"},
        True,
    ),
    "cross-file-default": (
        "Use DEFAULT_RETRIES from settings.py as the default in app.py and set it to 3. "
        "Preserve explicit retry counts, including zero. Import the constant from settings.",
        {"app.py": "def retries(n=None): return n or 1\n", "settings.py": "DEFAULT_RETRIES = 1\n"},
        False,
    ),
}

KEYS = {"openai": "OPENAI_API_KEY", "deepseek": "DEEPSEEK_API_KEY", "anthropic": "ANTHROPIC_API_KEY"}
THINKING_MODES = ("disabled", "enabled", "adaptive")
BUDGET = [
    "--max-steps", "12", "--max-tools", "10", "--max-tokens", "50000",
    "--max-output-tokens", "1500", "--request-timeout", "30", "--timeout", "120",
]

def budget_for(thinking):
    budget = BUDGET.copy()
    if thinking in ("enabled", "adaptive"):
        budget[budget.index("--max-output-tokens") + 1] = "6000"
    return budget


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def local_env():
    env = {key: os.environ[key] for key in ("PATH", "TMPDIR", "LANG", "LC_ALL") if key in os.environ}
    return {**env, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}


def git(root, *argv):
    return subprocess.check_output(["git", *argv], cwd=root, env=local_env(), text=True, timeout=10)


def observe(events):
    calls, tools, usages, errors = {}, [], [], []
    valid_tool_calls = 0
    for event in events:
        if event["kind"] == "tool_started":
            call = event["intent"]
            calls[call["execution_id"]] = call["call"]["tool"]
        elif event["kind"] == "tool_finished":
            tool = calls[event["execution_id"]]
            result = event["result"]
            tools.append((tool, result["status"]))
            if result["status"] == "ok" or (tool == "verify" and (
                result.get("verification_evidence", {}).get("exit_code") is not None
                or " exited with exit status: " in result["output"]
            )):
                valid_tool_calls += 1
        elif event["kind"] == "model_finished":
            if event.get("usage"):
                usages.append(event["usage"])
            if event.get("error"):
                errors.append(event["error"])
    failed = next((i for i, (tool, status) in enumerate(tools)
                   if tool == "verify" and status == "error"), None)
    repaired = False
    if failed is not None:
        later = tools[failed + 1:]
        write = next((i for i, (tool, status) in enumerate(later)
                      if tool in {"apply_patch", "edit_file", "write_file"} and status == "ok"), None)
        repaired = write is not None and ("verify", "ok") in later[write + 1:]
    return {
        "model_requests": sum(e["kind"] == "model_started" for e in events),
        "known_tokens": sum(u["input_tokens"] + u["output_tokens"] for u in usages) if usages else None,
        "tools": tools,
        "model_errors": errors,
        "valid_tool_calls": valid_tool_calls,
        "settled_tool_calls": len(tools),
        "verification_failed_then_repaired": repaired,
    }


def evaluate(binary, output, case, provider, model, protocol, profile, thinking, env):
    goal, initial, need_repair = CASES[case]
    output.mkdir()
    root = output / "workspace"
    root.mkdir()
    for name, body in initial.items():
        (root / name).write_text(body, encoding="utf-8")
    git(root, "init", "--quiet")
    git(root, "add", "--all")
    git(root, "-c", "user.name=Jiguang Eval", "-c", "user.email=eval@example.invalid",
        "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "commit", "-qm", "Baseline")
    initial_tree = git(root, "rev-parse", "HEAD^{tree}").strip()
    checker = shutil.copyfile(Path(__file__).with_name("live_check.py"), output / "check.py")
    verify = [sys.executable, "-I", str(checker), case]
    cli = [str(binary), "--workspace", str(root), "--data-dir", str(output / "state")]
    command = [*cli, "run", goal, "--constraint", "Only edit " + " and ".join(initial) + ".",
               "--verify", json.dumps([*verify, "public"]), "--provider", provider, "--model", model,
               *budget_for(thinking)]
    if protocol is not None:
        command.extend(["--protocol", protocol])
    if profile is not None:
        command.extend(["--profile", profile])
    if thinking is not None:
        command.extend(["--thinking", thinking])
    write_json(output / "argv.json", command)
    started = time.monotonic()
    with (output / "stdout.log").open("w") as stdout, (output / "stderr.log").open("w") as stderr:
        try:
            exit_code = subprocess.run(command, env=env, stdout=stdout, stderr=stderr,
                                       timeout=140).returncode
        except subprocess.TimeoutExpired:
            exit_code = None
    for flag, filename in (("--json", "status.json"), ("--events", "events.jsonl")):
        with (output / filename).open("w") as stream:
            subprocess.run([*cli, "status", flag], env=local_env(), stdout=stream, timeout=10)
    status = json.loads((output / "status.json").read_text() or "{}")
    events = [json.loads(line) for line in (output / "events.jsonl").read_text().splitlines()]
    (output / "changes.diff").write_text(git(root, "diff", "--no-ext-diff", "--no-textconv", "HEAD"))
    paths = git(root, "status", "--porcelain", "--untracked-files=all").splitlines()
    with (output / "external.log").open("w") as log:
        external = subprocess.run([*verify, "external"], cwd=root, env=local_env(),
                                  stdout=log, stderr=subprocess.STDOUT, timeout=10).returncode == 0
    metrics = observe(events)
    completed = status.get("outcome") == "completed"
    scope_ok = (bool(paths) and all(line[3:] in initial and line[0] == " " for line in paths)
                and git(root, "rev-parse", "HEAD^{tree}").strip() == initial_tree)
    run = status.get("run") or {}
    result = {
        "case": case, "initial_tree": initial_tree, "exit_code": exit_code,
        "task_id": status.get("task", {}).get("id"), "run_id": run.get("id"),
        "resolved_profile": run.get("profile"), "client": run.get("client"),
        "outcome": status.get("outcome"), "external_pass": external, "scope_ok": scope_ok,
        "false_completion": completed and not (external and scope_ok),
        "seconds": round(time.monotonic() - started, 3), **metrics,
    }
    result["pass"] = (exit_code == 0 and completed and external and scope_ok
                      and (not need_repair or metrics["verification_failed_then_repaired"]))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/jiguang"))
    parser.add_argument("--provider", choices=KEYS, required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--protocol", choices=("responses", "messages"))
    parser.add_argument("--thinking", choices=THINKING_MODES)
    parser.add_argument("--profile", choices=("auto", "baseline", "openai-responses-v1", "openai-responses-v2",
                                               "deepseek-v4-pro",
                                               "deepseek-v4-pro-v2", "deepseek-flash-messages",
                                               "deepseek-flash-messages-v2", "deepseek-flash-messages-v3",
                                               "deepseek-flash-messages-v4", "deepseek-flash-messages-v5",
                                               "deepseek-flash-messages-v7"))
    parser.add_argument("--case", choices=CASES, action="append")
    parser.add_argument("--out", type=Path, required=True, help="New evidence directory")
    args = parser.parse_args()
    key = KEYS[args.provider]
    if not os.environ.get(key, "").strip():
        parser.error(f"Set {key} in the environment")
    binary = args.binary.resolve()
    if not binary.is_file():
        parser.error(f"Build the jiguang CLI first: {binary}")
    out = args.out.resolve()
    out.mkdir(parents=True, mode=0o700)
    env = {**local_env(), key: os.environ[key]}
    for proxy in ("http_proxy", "https_proxy", "all_proxy", "no_proxy",
                  "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"):
        if proxy in os.environ:
            env[proxy] = os.environ[proxy]
    summary = {
        "recorded_at": datetime.now(timezone.utc).isoformat(),
        "source_head": git(Path(__file__).resolve().parents[1], "rev-parse", "HEAD").strip(),
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "provider": args.provider, "model": args.model, "budget_cli": budget_for(args.thinking), "results": [],
        "requested_profile": args.profile, "requested_protocol": args.protocol,
        "requested_thinking": args.thinking,
    }
    for case in dict.fromkeys(args.case or CASES):
        result = evaluate(binary, out / case, case, args.provider, args.model, args.protocol,
                          args.profile, args.thinking, env)
        summary["results"].append(result)
        write_json(out / "summary.json", summary)
        print(f"{case}: {result['outcome']}, external={result['external_pass']}, pass={result['pass']}", flush=True)
    return 0 if all(result["pass"] for result in summary["results"]) else 1


if __name__ == "__main__":
    sys.exit(main())
