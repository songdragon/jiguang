#!/usr/bin/env python3
"""Prepare, run and score isolated trials of the pinned Jiguang acceptance-view task."""

import argparse
from collections import defaultdict
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import sqlite3
import subprocess
import sys
import tempfile
import time
import traceback

sys.dont_write_bytecode = True
from holdout_status import run_holdout, scope
from public_status import behavior, build, cli, compatibility, quality, run, succeeded

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
sys.path.insert(0, str(ROOT / "evals"))
from recover import FAULT, WRITES
from live import KEYS, local_env, observe, write_json

PIN = "56ac7e3cfb0b38c84fe54ffa6e0972732f3dc401"
TREE = "389a38659174c3b6a5129014002fa89cc49293d9"
SETTINGS = {
    "openai": ("gpt-6.2-sol", "openai-responses-v2", "--protocol", "responses"),
    "deepseek": ("deepseek-flash", "deepseek-flash-messages-v7",
                 "--protocol", "messages", "--thinking", "enabled"),
}
BUDGET = ["--max-steps", "40", "--max-tools", "60", "--max-tokens", "225000",
          "--max-output-tokens", "6000", "--max-input-bytes", "115000",
          "--request-timeout", "80", "--timeout", "600", "--max-runs", "3"]
CHECKS = {
    "behavior": "REPRODUCE before editing, then rerun for FINAL delivery. Check current and stale evidence.",
    "compatibility": "FINAL only. Preserve the legacy status text, JSON and event outputs.",
    "quality": "FINAL only. Run rustfmt, strict Clippy and the locked workspace tests.",
}


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_command(out, baseline, name, *, argument_diagnostics=False):
    command = [sys.executable, "-I", str(HERE / "public_status.py"), name,
               str(baseline), str(out / "public-target")]
    if argument_diagnostics and name == "compatibility":
        command.append("--argument-diagnostics")
    return command


def prepare(out, baseline, *, argument_diagnostics=False):
    out.mkdir(mode=0o700)
    repo = out / "workspace"
    succeeded(run(["git", "clone", "--quiet", "--no-local", "--no-checkout", ROOT, repo], ROOT))
    succeeded(run(["git", "checkout", "--quiet", "--detach", PIN], repo))
    succeeded(run(["git", "remote", "remove", "origin"], repo))
    assert succeeded(run(["git", "rev-parse", "HEAD^{tree}"], repo)).strip() == TREE
    definition = (HERE / "task.md").read_text()
    prompts = ["Work in this isolated Git workspace:", str(repo), "",
               definition, "", "Use these exact registered commands from the workspace in the stated order:"]
    for name in CHECKS:
        command = shlex.join(verify_command(out, baseline, name, argument_diagnostics=argument_diagnostics))
        prompts.append(f"- {name} ({CHECKS[name]}): {command}")
    (out / "desktop-task.md").write_text("\n".join(prompts) + "\n")
    write_json(out / "manifest.json", {
        "commit": PIN, "tree": TREE, "reference_binary_sha256": sha(baseline),
        "task_sha256": sha(HERE / "task.md"), "public_checker_sha256": sha(HERE / "public_status.py"),
        "holdout_sha256": sha(HERE / "holdout_status.py"),
        "argument_diagnostics": argument_diagnostics,
    })


def status(binary, out, flag="--json"):
    return succeeded(cli(binary, out / "workspace", out / "state", "status", flag))


def verify_interruption(out, interrupted):
    intent = interrupted["pending_operation"]
    assert interrupted["outcome"] == "interrupted" and intent["call"]["tool"] in WRITES, interrupted["outcome"]
    for change in intent["effect"]["files"]:
        assert sha(out / "workspace" / change["path"]) == change["after"]
    return intent["execution_id"]


def live(out, baseline, runner, provider, interrupt, *,
         argument_diagnostics=False, resume_input="", budget=None, seed_reads=(), thinking=None):
    repo, state = out / "workspace", out / "state"
    run_env = local_env()
    run_env["HOME"] = os.environ["HOME"]
    credential = KEYS[provider]
    run_env[credential] = os.environ[credential]
    fake = out / "seed.json"
    write_json(fake, [
        {"action": "tool", "call": {"tool": "read_file", "path": path,
                                   "start_line": start, "end_line": end}}
        for path, start, end in seed_reads
    ] + [{"action": "needs_input", "message": "Start the selected model."}])
    criteria = []
    for name, requirement in CHECKS.items():
        criteria.extend(["--accept", json.dumps(dict(
            id=name, requirement=requirement,
            argv=verify_command(out, baseline, name, argument_diagnostics=argument_diagnostics),
        ))])
    seed = cli(runner, repo, state, "run", (HERE / "task.md").read_text(), *criteria,
               "--fake-script", fake)
    assert seed.returncode == 1, (seed.returncode, seed.stderr)
    if seed_reads:
        rows = map(json.loads, status(runner, out, "--events").splitlines())
        results = [row["result"] for row in rows if row["kind"] == "tool_finished"]
        assert len(results) == len(seed_reads)
        assert all(result["status"] == "ok" and result.get("file_read_sha256") for result in results)
    task = json.loads(status(runner, out))["task"]["id"]
    model, profile, *protocol = SETTINGS[provider]
    if thinking is not None:
        assert "--thinking" in protocol
        protocol[protocol.index("--thinking") + 1] = thinking
    run_budget = BUDGET if budget is None else budget
    resume = [runner, "--workspace", repo, "--data-dir", state, "resume", task,
              "--provider", provider, "--model", model, "--profile", profile, *protocol, *run_budget]
    if resume_input:
        resume.extend(["--input", resume_input])
    (database,) = state.glob("*/tasks.sqlite3")
    write_json(out / "runner.json", {
        "binary_sha256": sha(runner), "provider": provider, "model": model, "profile": profile,
        "options": [str(value) for value in resume], "task_id": task,
    })
    interrupted = None
    if interrupt:
        with sqlite3.connect(database) as connection:
            connection.executescript(FAULT)
        try:
            result = run_live(resume, out / "faulted.log", repo, run_env)
        finally:
            with sqlite3.connect(database) as connection:
                connection.execute("DROP TRIGGER stop_after_write")
        state_after_write = json.loads(status(runner, out))
        write_json(out / "interrupted.json", state_after_write)
        if result != 2 or state_after_write["pending_operation"] is None:
            return collect_trace(out, runner, result, task, None)
        interrupted = verify_interruption(out, state_after_write)
    exit_code = run_live(resume, out / "run.log", repo, run_env)
    return collect_trace(out, runner, exit_code, task, interrupted)


def collect_trace(out, runner, exit_code, task, interrupted):
    final = json.loads(status(runner, out))
    rows = [json.loads(line) for line in status(runner, out, "--events").splitlines()]
    write_json(out / "final-status.json", final)
    (out / "events.jsonl").write_text("".join(json.dumps(row) + "\n" for row in rows))
    return trace(rows, final, task, exit_code, interrupted)


def run_live(argv, log, cwd, env):
    with log.open("wb") as output:
        return subprocess.run(argv, cwd=cwd, env=env, stdout=output, stderr=subprocess.STDOUT,
                              timeout=1850).returncode


def trace(rows, final, task, exit_code, interrupted):
    intents, check_results, writes = {}, [], []
    reconciled = []
    external_reads = []
    verifier_paths = [Path(check["argv"][2]) for check in final["task"]["acceptance_criteria"]]
    for row in rows:
        if row["kind"] == "tool_started":
            intent = row["intent"]
            intents[intent["execution_id"]] = intent["call"]
            if intent["call"]["tool"] in WRITES:
                writes.append(row["seq"])
            if intent["call"]["tool"] == "read_file":
                path = intent["call"]["path"]
                if any(str(verifier) == path or str(verifier).endswith("/" + path)
                       for verifier in verifier_paths):
                    external_reads.append(row["seq"])
        if row["kind"] == "tool_finished":
            call = intents[row["execution_id"]]
            if call["tool"] == "verify":
                check_results.append((row["seq"], call["criterion_id"], row["result"]["status"]))
            if row["execution_id"] == interrupted:
                reconciled.append(row)
    first_write = min(writes, default=float("inf"))
    checks = final["report"]["verified_checks"]
    snapshot = final["report"]["workspace_snapshot"]
    valid = [proof["criterion_id"] for proof in checks
             if proof["evidence"]["before"] == proof["evidence"]["after"] == snapshot]
    recovery = None
    if interrupted:
        starts = [row for row in rows if row["kind"] == "tool_started" and
                  row["intent"]["execution_id"] == interrupted]
        confirmation, = reconciled
        resumed = next(row for row in rows if row["kind"] == "run_started" and
                       row["run"]["resumed_from"] == starts[0]["run_id"])
        first_request = next(row for row in rows if row["run_id"] == resumed["run_id"] and
                             row["kind"] == "model_started")
        assert len(starts) == 1 and confirmation["reconciled"] and confirmation["result"]["status"] == "ok"
        assert final["task"]["id"] == task and confirmation["seq"] < first_request["seq"]
        recovery = dict(execution_id=interrupted, original_run=starts[0]["run_id"],
                        resumed_run=resumed["run_id"], reconciled_seq=confirmation["seq"],
                        first_resumed_request=first_request["seq"], execution_count=len(starts))
    failed = [check for check in check_results if check[2] == "error"]
    before_write = [check for check in check_results if check[0] < first_write]
    provider_runs = [row["run_id"] for row in rows if row["kind"] == "run_started"
                     and row["run"]["model"]["provider"] != "fake"]
    provider_rows = [row for row in rows if row["run_id"] in provider_runs]
    previous_reads = repeated_source_reads(provider_rows, intents, first_write)
    return dict(outcome=final["outcome"], exit_code=exit_code, current_snapshot=snapshot,
                verified_criteria=valid, missing=final["current_missing_checks"],
                requested_approval=final["pending_approval"], human_interventions=0,
                provider_runs=len(provider_runs), first_write_seq=min(writes, default=None),
                external_verifier_reads=external_reads,
                previously_read_source=previous_reads,
                checks_before_write=before_write,
                reproduced_feature_gap=any(check[1:] == ("behavior", "error") for check in before_write),
                final_only_checks_before_write=[check[1] for check in before_write if check[1] != "behavior"],
                last_failed_check=failed[-1] if failed else None, successful_recovery=recovery,
                request_bytes=sum(row["input_bytes"] for row in provider_rows if row["kind"] == "model_started"),
                **observe(provider_rows))


def repeated_source_reads(rows, intents, stop):
    already_read = defaultdict(set)
    reads, repeats = 0, 0
    for row in rows:
        if row["seq"] >= stop:
            break
        if row["kind"] != "tool_finished":
            continue
        call = intents[row["execution_id"]]
        result = row["result"]
        digest = result.get("file_read_sha256")
        if call["tool"] != "read_file" or result["status"] != "ok" or not digest:
            continue
        lines = set(re.findall(r"(?m)^(\d+) \| ", result["output"]))
        if lines:
            reads += 1
            previous = already_read[call["path"], digest]
            repeats += lines <= previous
            previous.update(lines)
    return {"reads_before_first_write": reads, "fully_previously_observed": repeats}


def judge(out, baseline):
    repo = out / "workspace"
    output = {"holdout_sha256": sha(HERE / "holdout_status.py")}
    try:
        output["changed"] = scope(repo, PIN)
        target = out / "judge-target"
        candidate = build(repo, target)
        for check in (behavior, compatibility):
            with tempfile.TemporaryDirectory(prefix="jiguang-judge-") as scratch:
                check(baseline, candidate, Path(scratch))
            output[check.__name__] = True
        run_holdout(baseline, candidate, FAULT)
        output["holdout"] = True
        quality(repo, target)
        output["quality"] = True
        output["pass"] = True
    except (AssertionError, OSError, subprocess.SubprocessError):
        output.update({"pass": False, "error": traceback.format_exc(limit=5)})
    patch = succeeded(run(["git", "diff", "--binary", PIN], repo))
    for path in succeeded(run(["git", "ls-files", "--others", "--exclude-standard"], repo)).splitlines():
        addition = run(["git", "diff", "--no-index", "--binary", "--", os.devnull, path], repo)
        assert addition.returncode == 1, addition.stderr
        patch += addition.stdout
    (out / "changes.diff").write_text(patch)
    output["patch_sha256"] = sha(out / "changes.diff")
    write_json(out / "grade.json", output)
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "live", "judge", "score-live"))
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--runner", type=Path)
    parser.add_argument("--provider", choices=SETTINGS)
    parser.add_argument("--interrupt", action="store_true")
    parser.add_argument("--argument-diagnostics", action="store_true")
    parser.add_argument("--resume-input-file", type=Path, help="Read optional guidance for the live Run.")
    args = parser.parse_args()
    out, baseline = args.out.resolve(), args.baseline.resolve(strict=True)
    if args.action in ("prepare", "live"):
        prepare(out, baseline, argument_diagnostics=args.argument_diagnostics)
    if args.action == "prepare":
        return 0
    if args.action == "judge":
        return 0 if judge(out, baseline)["pass"] else 1
    if args.action == "score-live":
        if args.runner is None:
            parser.error("Scoring a saved live trial requires --runner.")
        return score_saved_trial(out, baseline, args.runner.resolve(strict=True), args.interrupt)
    if args.runner is None or args.provider is None:
        parser.error("Live trials require --runner and --provider.")
    guidance = args.resume_input_file.read_text() if args.resume_input_file else ""
    started = time.monotonic()
    result = live(out, baseline, args.runner.resolve(strict=True), args.provider, args.interrupt,
                  argument_diagnostics=args.argument_diagnostics, resume_input=guidance)
    result["seconds"] = round(time.monotonic() - started, 3)
    return score_trial(out, baseline, result, args.interrupt)


def score_saved_trial(out, baseline, runner, interrupt):
    final = json.loads(status(runner, out))
    receipt = json.loads((out / "receipt.json").read_text()) if (out / "receipt.json").exists() else {}
    code = receipt.get("exit_code", 0 if final["outcome"] == "completed" else 1)
    execution = receipt.get("successful_recovery")
    execution_id = execution["execution_id"] if execution else None
    result = collect_trace(out, runner, code, final["task"]["id"], execution_id)
    if "seconds" in receipt:
        result["seconds"] = receipt["seconds"]
    return score_trial(out, baseline, result, interrupt)


def score_trial(out, baseline, result, interrupt):
    result["grade"] = grade = judge(out, baseline)
    result["false_completion"] = result["outcome"] == "completed" and not grade["pass"]
    result["delivered"] = result["outcome"] == "completed" and grade["pass"] and (
        set(result["verified_criteria"]) == set(CHECKS)
        and result["reproduced_feature_gap"] and not result["final_only_checks_before_write"]
        and (not interrupt or result["successful_recovery"] is not None)
    )
    write_json(out / "receipt.json", result)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result["delivered"] else 1


if __name__ == "__main__":
    sys.exit(main())
