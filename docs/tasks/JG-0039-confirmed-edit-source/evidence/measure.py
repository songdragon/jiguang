"""Measure post-write rereads and request cost from the matrix's CLI event exports."""

from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import sys


CASE = re.compile(r"(semver|percent-encoding|refactor)-(openai|deepseek)-(control|receipt)-(\d+)")
LINE = re.compile(r"(?m)^(\d+) \| ")


def view(rows, project, provider, arm, repeat):
    summary = json.loads((rows / "summary.json").read_text())
    status = json.loads((rows / "status.json").read_text())
    events = [json.loads(line) for line in (rows / "events.jsonl").read_text().splitlines()]
    started, latest, windows = {}, {}, {}
    counts = Counter()
    reads = []
    errors = []
    for event in events:
        kind = event["kind"]
        if kind == "model_started":
            counts["requests"] += 1
            counts["request_bytes"] += event["input_bytes"]
            if counts["confirmed_changed_files"]:
                counts["post_write_request_bytes"] += event["input_bytes"]
        elif kind == "model_finished":
            if usage := event.get("usage"):
                counts["input_tokens"] += usage["input_tokens"]
                counts["output_tokens"] += usage["output_tokens"]
            if error := event.get("error"):
                errors.append(error.get("kind") if isinstance(error, dict) else str(error))
        elif kind == "tool_started":
            intent = event["intent"]
            started[intent["execution_id"]] = intent
        elif kind == "tool_finished":
            result = event["result"]
            counts["tools"] += 1
            intent = started[event["execution_id"]]
            call, effect = intent["call"], intent["effect"]
            if result["status"] == "skipped":
                continue
            if effect == "command":
                evidence = result.get("verification_evidence", {})
                if not evidence or evidence.get("after") != evidence.get("before"):
                    windows.clear()
            if isinstance(effect, dict):
                for change in effect.get("files", []):
                    path = change["path"]
                    windows.pop(path, None)
                    if result["status"] == "ok" and change["before"] != change["after"]:
                        counts["confirmed_changed_files"] += 1
                        latest[path] = change["after"]
                        receipt = result.get("confirmed_edit_source")
                        if receipt and receipt["sha256"] == change["after"]:
                            counts["source_receipts"] += 1
                            windows[path] = set(LINE.findall(receipt["lines"]))
            if call["tool"] == "read_file" and result["status"] == "ok":
                path = call["path"]
                digest = result.get("file_read_sha256")
                if digest and digest == latest.get(path):
                    source = set(LINE.findall(result["output"]))
                    reads.append({
                        "seq": event["seq"], "path": path, "digest": digest,
                        "from": call.get("start_line"), "through": call.get("end_line"),
                        "returned_line_count": len(source),
                        "receipt_line_overlap": len(source & windows.get(path, set())),
                    })
                elif path in latest:
                    windows.pop(path, None)
    return {
        "project": project, "provider": provider, "arm": arm, "repeat": int(repeat),
        "initial_tree": summary["initial_tree"],
        "outcome": summary["outcome"],
        "passed": summary["passed"] if project == "refactor" else summary["pass"],
        "elapsed_seconds": round((events[-1]["at_ms"] - events[0]["at_ms"]) / 1000, 3),
        "final_snapshot": status["report"]["workspace_snapshot"],
        "verified_criteria": [entry["criterion_id"] for entry in status["report"]["verified_checks"]],
        "missing_criteria": status["current_missing_criteria"],
        "patch_sha256": hashlib.sha256((rows / "changes.diff").read_bytes()).hexdigest(),
        "independent_exit": summary.get("independent_exit"),
        "independent_no_default_exit": summary.get("independent_no_default_exit"),
        "independent_doctest_exit": summary.get("doctest_exit"),
        "independent_msrv_exit": summary.get("independent_msrv_exit"),
        "false_completion": summary.get("false_completion"),
        "request_count": counts["requests"],
        "request_bytes": counts["request_bytes"],
        "post_write_request_bytes": counts["post_write_request_bytes"],
        "input_tokens": counts["input_tokens"],
        "output_tokens": counts["output_tokens"],
        "known_tokens": counts["input_tokens"] + counts["output_tokens"],
        "tool_count": counts["tools"],
        "confirmed_changed_files": counts["confirmed_changed_files"],
        "source_receipts": counts["source_receipts"],
        "same_digest_reads_after_edit": len(reads),
        "read_details": reads,
        "model_errors": errors,
    }


if __name__ == "__main__":
    rows = []
    missing = []
    for directory in sorted(Path(sys.argv[1]).iterdir()):
        if directory.is_dir() and (match := CASE.fullmatch(directory.name)):
            if (directory / "summary.json").is_file():
                rows.append(view(directory, *match.groups()))
            else:
                missing.append(directory.name)
    print(json.dumps({"runs": rows, "missing": missing}, indent=2))
