#!/usr/bin/env python3
"""Build and run both arms of the early compile scheduling experiment."""
import argparse
from collections import Counter
import hashlib
import json
import re
from pathlib import Path
import shutil
import sys
import time

sys.dont_write_bytecode = True
import grade

sys.path.insert(0, str(grade.OLDER))
import migration_live as models

FLAG = "JIGUANG_EVAL_EARLY_COMPILE"
MARK = "Evaluation: early registered compile check"
BUDGET = [
    "--max-runs", "1", "--max-steps", "32", "--max-tools", "46", "--max-tokens", "180000",
    "--max-input-bytes", "96000", "--max-output-tokens", "6000", "--request-timeout", "80",
    "--timeout", "450",
]
DRIVER = '''
        if early_compile
            && let Some(should_run) = early_compile::after_behavior(ledger, run, &workspace)
        {
            early_compile = false;
            if should_run {
                eprintln!("Evaluation: early registered compile check");
                queue_runtime_tool(
                    ledger,
                    store,
                    ToolCall::Verify {
                        criterion_id: "compile".into(),
                    },
                    &mut control.on_event,
                )?;
                if let Some(stop) =
                    execute_batch(ledger, store, tools, run, control, work, &mut progress).await?
                {
                    return Ok(stop);
                }
                continue;
            }
        }
'''


def splice(text, anchor, replacement):
    assert text.count(anchor) == 1, anchor
    return text.replace(anchor, replacement)


def build(out):
    out.mkdir()
    source = out / "source"
    grade.checkout(source)
    run_rs = source / "crates/jiguang-core/src/run.rs"
    text = run_rs.read_text()
    text = splice(text, "mod diagnostic_repair;", "mod diagnostic_repair;\nmod early_compile;")
    anchor = "    let mut feedback = String::new();"
    text = splice(text, anchor,
                  f'    let mut early_compile = std::env::var_os("{FLAG}").is_some();\n' + anchor)
    anchor = "        let missing = completion::missing(&ledger.task, &ledger.history, &workspace);"
    run_rs.write_text(splice(text, anchor, DRIVER + anchor))
    shutil.copyfile(grade.HERE / "early_compile.rs",
                    source / "crates/jiguang-core/src/run/early_compile.rs")
    result = grade.run(["cargo", "build", "--offline", "--locked", "-p", "jiguang-cli"], source)
    (out / "build.log").write_text(result.stdout + result.stderr)
    grade.succeeded(result)
    shutil.copy2(source / "target/debug/jiguang", out / "jiguang")


def activity(events):
    current_request = 0
    writes, checks, intents, by_batch = [], [], {}, {}
    for event in events:
        kind, seq = event["kind"], event["seq"]
        if kind == "model_started":
            current_request = seq
        if kind == "tool_batch_accepted":
            for planned in event["calls"]:
                by_batch[planned["execution_id"]] = bool(planned.get("replay"))
        if kind == "tool_started":
            intents[event["intent"]["execution_id"]] = event["intent"]
        if kind != "tool_finished" or event["result"]["status"] == "skipped":
            continue
        intent = intents[event["execution_id"]]
        call, result = intent["call"], event["result"]
        if call["tool"] in {"apply_patch", "write_file", "edit_file"} and result["status"] == "ok":
            writes.append({"seq": seq, "model_started": current_request, "call": call["tool"]})
        if call["tool"] == "verify":
            proof = result.get("verification_evidence") or {}
            err_codes = sorted(set(re.findall(r"\berror\[(E\d+)\]", result["output"])))
            checks.append({
                "seq": seq, "model_started": current_request, "criterion": call["criterion_id"],
                "status": result["status"], "exit_code": proof.get("exit_code"),
                "snapshot": (proof.get("before") or {}).get("fingerprint"),
                "same_snapshot": proof.get("before") is not None and proof.get("before") == proof.get("after"),
                "model_tool": by_batch[event["execution_id"]], "compiler_codes": err_codes,
            })
    return writes, checks


def prewrite_usage(events, first_write):
    finished = [event for event in events if event["kind"] == "model_finished"]
    before = [event for event in finished if event["seq"] < first_write]

    def usage(event, kind):
        return (event.get("usage") or {}).get(kind) or 0

    discovery = [event["intent"]["call"] for event in events if event["kind"] == "tool_started"
                 and event["seq"] < first_write and event["intent"]["call"]["tool"]
                 in {"list_files", "read_file", "search"}]
    in_repo_reads = Counter(call["path"] for call in discovery
                            if call["tool"] == "read_file" and not Path(call["path"]).is_absolute())
    return {
        "input_tokens": sum(usage(event, "input_tokens") for event in finished),
        "prewrite_tokens": sum(usage(event, "input_tokens") + usage(event, "output_tokens")
                               for event in before),
        "prewrite_requests": len(before),
        "prewrite_discovery": len(discovery),
        "prewrite_duplicate_discovery": len(discovery) - len({
            json.dumps(call, sort_keys=True) for call in discovery}),
        "prewrite_read_paths": in_repo_reads,
    }


def run(case, runner, provider, arm, quality_arm=None):
    grade.prepare(case, preflight=False)
    repo = case / "workspace"
    base = [runner, "--workspace", repo, "--data-dir", case / "state"]
    bindings = models.provider_args(provider)
    goal = grade.GOAL.read_text()
    checks = grade.registered(case)
    if quality_arm:
        goal += "\nRun the registered standalone format check before the final quality check.\n"
        checks.insert(2, {"id": "format", "requirement": "Run Rustfmt in check mode.",
                          "argv": ["cargo", "fmt", "--all", "--", "--check"]})
    args = [*base, "run", goal, *bindings, *BUDGET]
    for check in checks:
        args.extend(["--accept", json.dumps(check)])
    env = models.model_env(provider)
    if arm == "early":
        env[FLAG] = "1"
    if quality_arm == "scoped":
        env["JIGUANG_EVAL_PREFER_REPAIR"] = "1"
        env["JIGUANG_EVAL_SCOPED_FORMAT"] = "1"
    started = time.monotonic()
    code = models.common.run_live(args, case / "run.log", repo, env)
    seconds = round(time.monotonic() - started, 2)
    final = json.loads(grade.succeeded(grade.run([*base, "status", "--json"], repo)))
    events = [json.loads(line) for line in grade.succeeded(grade.run(
        [*base, "status", "--events"], repo)).splitlines()]
    grade.write(case / "status.json", final)
    (case / "events.jsonl").write_text("".join(json.dumps(event) + "\n" for event in events))
    results = grade.run([sys.executable, "-I", grade.HERE / "grade.py", "judge", "--case", case],
                        repo, timeout=850)
    (case / "judge.log").write_text(results.stdout + results.stderr)
    assert (results.returncode == 0) == json.loads((case / "grade.json").read_text())["pass"]
    record_receipt(case, runner, provider, arm, quality_arm, code, seconds)


def record_receipt(case, runner, provider, arm, quality_arm, code, seconds):
    final = json.loads((case / "status.json").read_text())
    events = [json.loads(line) for line in (case / "events.jsonl").read_text().splitlines()]
    required = {item["id"] for item in final["task"]["acceptance_criteria"]}
    goal = final["task"]["goal"]
    grade_ok = json.loads((case / "grade.json").read_text())
    writes, checks = activity(events)
    report, run = final["report"], final["run"]
    first_write = writes[0]["seq"] if writes else float("inf")
    reproduced = any(row["seq"] < first_write and row["criterion"] == "behavior"
                     and row["status"] == "error" and row["same_snapshot"]
                     and row["snapshot"] == run["baseline"]["fingerprint"] for row in checks)
    proof = report["workspace_snapshot"]
    verified = [check["criterion_id"] for check in report["verified_checks"]
                if check["evidence"]["before"] == check["evidence"]["after"] == proof]
    activity_log = (case / "run.log").read_text()
    mark = activity_log.count(MARK)
    assert mark <= 1 and (arm == "early" or mark == 0)
    receipt = {
        "arm": arm, "provider": provider, "model": run["model"]["model"], "profile": run["profile"],
        "pin": grade.PIN, "initial_tree": grade.TREE, "runner_sha256": models.common.sha(runner),
        "goal_sha256": hashlib.sha256(goal.encode()).hexdigest(), "budget": run["budget"],
        "quality_arm": quality_arm,
        "early_routes": activity_log.count("Evaluation: prefer scoped repair"),
        "service_billing_error": "HTTP 402 Payment Required" in activity_log,
        "run_event_seconds": round((events[-1]["at_ms"] - events[0]["at_ms"]) / 1000, 3),
        "focused_source_reads": [
            call["call"]["path"] for event in events if event["kind"] == "tool_batch_accepted"
            for call in event["calls"] if call["call"]["tool"] == "read_file"
            and not call.get("replay")
        ],
        "outcome": report["outcome"], "exit_code": code, "seconds": seconds,
        "known_tokens": report["known_tokens"], "tools": report["tools"], "model_requests": report["steps"],
        "runtime_early_check": mark == 1, "reproduced": reproduced, "writes": writes, "checks": checks,
        **prewrite_usage(events, first_write),
        "verified_final_snapshot": verified, "independent": grade_ok,
        "delivered": grade_ok["pass"] and code == 0 and reproduced
        and report["outcome"] == "completed" and set(verified) == required,
    }
    grade.write(case / "receipt.json", receipt)
    print(json.dumps({key: receipt[key] for key in (
        "arm", "provider", "outcome", "known_tokens", "tools", "runtime_early_check", "delivered"
    )}, indent=2), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("build", "run"))
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--runner", type=Path)
    parser.add_argument("--provider", choices=("openai", "deepseek"))
    parser.add_argument("--arm", choices=("control", "early"))
    parser.add_argument("--quality-arm", choices=("control", "scoped"))
    args = parser.parse_args()
    if args.action == "build":
        build(args.out.resolve())
    elif not all((args.runner, args.provider, args.arm)):
        parser.error("run requires --runner, --provider and --arm")
    elif args.quality_arm and args.arm != "control":
        parser.error("Run the quality routing experiment with --arm control")
    else:
        run(args.out.resolve(), args.runner.resolve(strict=True), args.provider, args.arm,
            args.quality_arm)


if __name__ == "__main__":
    main()
