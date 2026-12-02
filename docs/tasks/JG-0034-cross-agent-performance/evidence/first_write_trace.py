"""Measure repeated source lines observed before the first attempted write."""

from collections import defaultdict
import json
from pathlib import Path
import re
import sys


def summarize(path):
    seen = defaultdict(set)
    pending = {}
    events = [json.loads(line) for line in path.read_text().splitlines()]
    first_write = None
    tokens = reads = line_count = repeated_lines = fully_repeated_reads = 0
    for event in events:
        match event["kind"]:
            case "model_finished":
                usage = event.get("usage") or {}
                tokens += (usage.get("input_tokens") or 0) + (usage.get("output_tokens") or 0)
            case "tool_started":
                intent = event["intent"]
                effect = intent["effect"]
                if isinstance(effect, dict) and "files" in effect:
                    first_write = event["seq"]
                    break
                pending[intent["execution_id"]] = intent["call"]
            case "tool_finished":
                call = pending.pop(event["execution_id"])
                result = event["result"]
                digest = result.get("file_read_sha256")
                if call["tool"] != "read_file" or result["status"] != "ok" or not digest:
                    continue
                lines = set(map(int, re.findall(r"(?m)^(\d+) \| ", result["output"])))
                if not lines:
                    continue
                observed = seen[(call["path"], digest)]
                repeat_count = len(lines & observed)
                reads += 1
                line_count += len(lines)
                repeated_lines += repeat_count
                fully_repeated_reads += repeat_count == len(lines)
                observed.update(lines)
    report = next(event["report"] for event in reversed(events) if event["kind"] == "run_settled")
    return {
        "label": path.parent.name,
        "first_write_seq": first_write,
        "known_tokens_through_first_write_request": tokens,
        "source_reads": reads,
        "returned_lines": line_count,
        "repeated_lines": repeated_lines,
        "fully_repeated_reads": fully_repeated_reads,
        "outcome": report["outcome"],
        "verified_criteria": [entry["criterion_id"] for entry in report["verified_checks"]],
    }


if __name__ == "__main__":
    print(json.dumps([summarize(Path(path)) for path in sys.argv[1:]], indent=2))
