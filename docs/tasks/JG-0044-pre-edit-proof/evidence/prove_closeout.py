"""Rebuild the GPT closeout request that lost the pre-edit failure."""

import argparse
from copy import deepcopy
import json
from pathlib import Path
import re


def encode(value, **options):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), **options)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trial", type=Path)
    parser.add_argument("--context-source", type=Path, required=True)
    parser.add_argument("--wire-dir", type=Path)
    parser.add_argument("--messages-dir", type=Path)
    args = parser.parse_args()
    rows = [json.loads(line) for line in (args.trial / "events.jsonl").read_text().splitlines()]
    status = json.loads((args.trial / "final-status.json").read_text())
    request = next(row for row in reversed(rows) if row["kind"] == "model_started")
    assert request["completion_only"] and not status["current_missing_checks"]
    previous = [row for row in rows if row["seq"] < request["seq"]]
    run = next(row["run"] for row in previous
               if row["kind"] == "run_started" and row["run_id"] == request["run_id"])
    assert not run["user_input"] and not run["granted_commands"]
    task = next(row["task"] for row in rows if row["kind"] == "task_created")
    assert not task["allowed_commands"] and task["revision"] == run["task_revision"]
    original_task = deepcopy(task)
    root = (args.trial / "workspace").resolve()
    fingerprint = status["report"]["workspace_snapshot"]
    attempts = [row["intent"] for row in previous if row["kind"] == "tool_started"]
    touched = sorted({c["path"] for intent in attempts
                      if isinstance(intent["effect"], dict) for c in intent["effect"].get("files", [])})
    first_edit = next(row["seq"] for row in previous if row["kind"] == "tool_started"
                      and isinstance(row["intent"]["effect"], dict))
    performed = [(row["seq"], row["result"].get("verification_evidence")) for row in previous
                 if row["kind"] == "tool_finished"]
    latest, failures = [], {}
    for check in task["acceptance_criteria"]:
        relevant = [(seq, proof) for seq, proof in performed if proof
                    and proof["criterion_id"] == check["id"] and proof["argv"] == check["argv"]
                    and proof["task_revision"] == task["revision"] and proof["exit_code"] is not None]
        _, current = relevant[-1]
        stable = current["before"] == current["after"]
        latest.append(dict(criterion_id=check["id"], exit_code=current["exit_code"],
                           matches_run_baseline=stable and current["before"] == run["baseline"],
                           matches_workspace=stable and current["before"] == fingerprint))
        failure = next((proof for seq, proof in relevant if seq < first_edit and proof["exit_code"] != 0
                        and proof["before"] == proof["after"]), None)
        if failure:
            failures[check["id"]] = dict(exit_code=failure["exit_code"],
                                         workspace_fingerprint=failure["before"]["fingerprint"])
        if any(Path(arg).is_absolute() and not Path(arg).is_relative_to(root)
               for arg in check["argv"][1:]):
            del check["argv"]
    used_tools = sum(row["kind"] == "tool_started" and row["run_id"] == run["id"] for row in previous)
    context = dict(
        task=task, project_instructions=(root / "AGENTS.md").read_text(), baseline=run["baseline"],
        workspace=fingerprint, changed_paths=touched, missing_criteria=[], observed_checks=latest,
        remaining_tool_calls=run["budget"]["tools"] - used_tools, granted_commands=[], user_input="",
        omitted_tool_exchanges=0,
    )
    instructions = json.loads(re.search(
        r'const COMPACT_COMPLETION_INSTRUCTIONS: &str = ("(?:[^"\\]|\\.)*");',
        args.context_source.read_text(),
    )[1])
    body = dict(
        instructions=instructions, input=[{"role": "user", "content": encode(context)}],
        model=run["model"]["model"], max_output_tokens=request["token_reservation"]["output_tokens"],
        store=False, stream=True,
    )
    baseline_wire = encode(body, sort_keys=True).encode()
    baseline = len(baseline_wire)
    assert baseline == request["input_bytes"], (baseline, request["input_bytes"])
    baseline_context = deepcopy(context)
    for check in latest:
        if failure := failures.get(check["criterion_id"]):
            check["failure_before_first_recorded_edit"] = failure
    body["input"][0]["content"] = encode(context)
    candidate_wire = encode(body, sort_keys=True).encode()
    candidate = len(candidate_wire)
    if args.wire_dir:
        args.wire_dir.mkdir(mode=0o700)
        (args.wire_dir / "baseline.json").write_bytes(baseline_wire)
        (args.wire_dir / "retained.json").write_bytes(candidate_wire)
    if args.messages_dir:
        args.messages_dir.mkdir(mode=0o700)
        for arm, facts in (("baseline", baseline_context), ("retained", context)):
            facts["task"] = original_task
            messages = dict(
                model="deepseek-flash", system=instructions, max_tokens=body["max_output_tokens"],
                messages=[dict(role="user", content=[dict(type="text", text=encode(facts))])],
                thinking={"type": "enabled"}, stream=True,
            )
            (args.messages_dir / f"{arm}.json").write_bytes(encode(messages, sort_keys=True).encode())
    print(json.dumps(dict(request_seq=request["seq"], logged_bytes=request["input_bytes"],
                          rebuilt_bytes=baseline, retained_failure_bytes=candidate,
                          current_checks=[x["criterion_id"] for x in latest], pre_edit_failures=failures),
                     indent=2))


if __name__ == "__main__":
    main()
