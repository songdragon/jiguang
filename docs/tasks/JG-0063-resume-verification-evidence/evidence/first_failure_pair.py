#!/usr/bin/env python3
"""Compare a live short verifier/source handoff with ordinary resume."""

import argparse
import json
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
OLDER_EVIDENCE = HERE.parents[1] / "JG-0062-regression-acceptance" / "evidence"
sys.path.insert(0, str(OLDER_EVIDENCE))
import regression_checkpoint as checkpoint
from regression_checkpoint import live, migration


SOURCE = Path("crates/jiguang-platform/src/providers/messages.rs")
ANCHOR = "    use jiguang_core::tool_specs::ToolSpec;"


def handoff(case):
    diagnosis = json.loads((case / "regression-gate.json").read_text())
    assert not diagnosis["pass"] and not diagnosis["added_tests"]
    source = (case / "workspace" / SOURCE).read_text()
    assert source.count(ANCHOR) == 1
    assert all(symbol in source for symbol in (
        "pub const DEEPSEEK_MESSAGES_ENDPOINT", "pub fn new(", "PromptItem::AssistantReplay",
        "MessagesThinking", "InputEstimateMethod::DeepSeekFlashMessages",
    ))
    return (
        "Current regression check: " + diagnosis["reason"] + "\n"
        f"Current target: {SOURCE}, existing tests module. Read just around "
        f"`{ANCHOR.strip()}` to obtain the version_id; use that existing import as the exact edit anchor. "
        "Minimal provider construction available here: "
        "`Messages::new(MessagesVendor::DeepSeek, DEEPSEEK_MESSAGES_ENDPOINT, \"deepseek-flash\", "
        "None, MessagesThinking::Disabled, None)`. The existing test demonstrates ModelRequest "
        "with items, tools, max_output_tokens, and allow_tools; use a plain PromptItem::Instructions as the item. "
        "Exercise prepare only, without a network call. Use the resulting bytes for an independent expected estimate "
        "and use the registered regression check as the first feedback after the test edit. "
        "Rerun behavior and quality on the final snapshot."
    )


def first_progress(case):
    first_write, first_runnable = None, None
    runs, tools = {}, {}
    known = 0
    for line in (case / "events.jsonl").open():
        event = json.loads(line)
        kind, run_id, seq = event["kind"], event["run_id"], event["seq"]
        if kind == "run_started":
            run = event["run"]
            runs[run_id] = run["model"]["provider"]
        if runs.get(run_id) == "fake":
            continue
        if kind == "model_finished" and (usage := event.get("usage")):
            known += usage["input_tokens"] + usage["output_tokens"]
        if kind == "tool_started":
            intent = event["intent"]
            tools[intent["execution_id"]] = intent["call"]
        if kind != "tool_finished":
            continue
        call = tools[event["execution_id"]]
        result = event["result"]
        if first_write is None and result["status"] == "ok" and call["tool"] in live.common.WRITES:
            first_write = {"seq": seq, "known_tokens": known, "path": call.get("path")}
        if first_runnable is None and first_write and call == {"tool": "verify", "criterion_id": "regression"}:
            result_text = result["output"]
            start = result_text.find('{\n  "pass":')
            if start >= 0:
                score, _ = json.JSONDecoder().raw_decode(result_text[start:])
                if score.get("unmodified_outcomes"):
                    first_runnable = {"seq": seq, "known_tokens": known, "tests": score["unmodified_outcomes"]}
    return {"first_write": first_write, "first_runnable_observed_at_verify": first_runnable}


def trial(case, runner, provider, treatment):
    task, start = checkpoint.prepare(case, runner, True, read_test_context=True,
                                     compact_history=True, regression_phase=True)
    repo, state = case / "workspace", case / "state"
    budget = checkpoint.BUDGET.copy()
    budget[budget.index("--max-tools") + 1] = "21"
    packet = handoff(case) if treatment else ""
    arguments = [runner, "--workspace", repo, "--data-dir", state, "resume", task, "--input",
                 checkpoint.INPUT + ("\n\n" + packet if packet else ""), *live.provider_args(provider), *budget]
    (case / "handoff.txt").write_text(packet)
    begin = time.monotonic()
    code = live.common.run_live(arguments, case / "run.log", repo, live.model_env(provider))
    checkpoint.settle(case, runner, provider, task, start, budget, code, time.monotonic() - begin, False)
    report = json.loads((case / "receipt.json").read_text())
    report.update(first_progress(case), first_failure_handoff=treatment)
    migration.write_json(case / "receipt.json", report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--runner", required=True, type=Path)
    parser.add_argument("--provider", choices=live.common.SETTINGS, required=True)
    parser.add_argument("--handoff", action="store_true")
    args = parser.parse_args()
    trial(args.out.resolve(), args.runner.resolve(strict=True), args.provider, args.handoff)


if __name__ == "__main__":
    main()
