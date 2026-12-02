from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import sys

EXACT_LINE = re.compile(r"^([1-9][0-9]*) \| ")


def read_lines(result):
    source = result["output"].splitlines()
    if not source:
        return set()
    if source[-1] == "[preview truncated]":
        source = source[:-2]  # The last visible source line may stop mid-line.
    return {int(match[1]) for line in source[1:] if (match := EXACT_LINE.match(line))}


def observe(source, run_id=None):
    events = [json.loads(line) for line in source.read_text().splitlines()]
    if run_id is not None:
        events = [event for event in events if event.get("run_id") == run_id]
    run, = [event["run"] for event in events if event["kind"] == "run_started"]
    ledger_sha256 = hashlib.sha256(source.read_bytes()).hexdigest()
    finished = next((e for e in reversed(events) if e["kind"] == "run_settled"), None)
    intents, before_write_calls, counters = {}, Counter(), Counter()
    observed_lines, repeated_commands = {}, Counter()
    input_tokens = output_tokens = requests = 0
    first_write = None
    errors = []
    for row in events:
        match row["kind"]:
            case "model_started":
                requests += 1
            case "model_finished":
                if row.get("usage"):
                    input_tokens += row["usage"]["input_tokens"]
                    output_tokens += row["usage"]["output_tokens"]
                if row.get("error"):
                    errors.append(row["error"])
            case "tool_started":
                intent = row["intent"]
                intents[intent["execution_id"]] = intent
            case "tool_finished":
                intent = intents[row["execution_id"]]
                result = row["result"]
                call = intent["call"]
                proof = result.get("verification_evidence")
                if proof and proof["after"] == proof["before"]:
                    key = json.dumps([
                        proof["task_revision"], proof["criterion_id"], proof["argv"],
                        proof["before"], proof["exit_code"]
                    ], sort_keys=True)
                    repeated_commands[key] += 1
                if result["status"] != "ok" or first_write is not None:
                    continue
                effect = intent["effect"]
                edits = effect.get("files", []) if isinstance(effect, dict) else []
                if any(edit.get("before") != edit["after"] for edit in edits):
                    first_write = {
                        "event_seq":row["seq"], "model_requests":requests,
                        "known_input_tokens":input_tokens, "known_output_tokens":output_tokens,
                        "paths":[edit["path"] for edit in edits],
                    }
                else:
                    before_write_calls[call["tool"]] += 1
                    if call["tool"] == "read_file" and result.get("file_read_sha256"):
                        version = (call["path"], result["file_read_sha256"])
                        lines = read_lines(result)
                        if lines:
                            seen = observed_lines.setdefault(version, set())
                            hit = lines & seen
                            counters["numbered_reads"] += 1
                            counters["numbered_lines"] += len(lines)
                            counters["overlapping_numbered_lines"] += len(hit)
                            counters["reads_with_overlap"] += int(bool(hit))
                            counters["reads_with_no_new_numbered_lines"] += int(lines == hit)
                            seen.update(lines)
    report = finished["report"] if finished else {}
    return {
        "source_sha256":ledger_sha256, "run":run["id"], "binding":{
            k:v for k,v in run["model"].items() if k != "api_key_env"
        }, "profile":run["profile"], "model_errors":errors, "first_write":first_write,
        "before_write_or_settlement":dict(before_write_calls), "observed_source_overlap":dict(counters),
        "same_snapshot_same_result_verification_repeats":sum(count-1 for count in repeated_commands.values()),
        "report":{key: report[key] for key in (
            "outcome", "known_tokens", "estimated_tokens", "unmeasured_requests",
            "token_budget_overrun", "missing_checks", "workspace_snapshot",
            "steps", "tools", "message",
        ) if key in report},
    }


if __name__ == "__main__":
    print(json.dumps(observe(Path(sys.argv[1])), indent=2))
