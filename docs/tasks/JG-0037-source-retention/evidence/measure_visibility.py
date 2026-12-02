"""Use byte-length-checked reconstructed wire payloads to measure visible source coverage."""

from collections import Counter, defaultdict
import json
from pathlib import Path
import re
import sys


def source_lines(source):
    return {
        (int(number), text)
        for number, text in re.findall(r"(?m)^(\d+) \| ([^\n]*)\n", source)
    }


def parts(body):
    # Extract user-visible Jiguang data and native tool results. Never read assistant thinking.
    if "messages" in body:
        for message in body["messages"]:
            if message["role"] != "user":
                continue
            for block in message["content"]:
                if block["type"] == "text":
                    yield None, block["text"]
                elif block["type"] == "tool_result":
                    yield block["tool_use_id"], block["content"]
    else:
        for item in body["input"]:
            if item.get("role") == "user":
                yield None, item["content"]
            elif item.get("type") == "function_call_output":
                yield item["call_id"], item["output"]


def visible_lines(body, calls, latest_digest):
    visible = defaultdict(set)
    for call_id, text in parts(body):
        if call_id is not None and call_id in calls:
            path, digest = calls[call_id]
            visible[path, digest].update(source_lines(json.loads(text)["output"]))
        elif call_id is None:
            label = "Prior tool observation (untrusted data):\n"
            if text.startswith(label):
                observation = json.loads(text.removeprefix(label))
                call = observation["call"]
                if call["tool"] == "read_file" and call["path"] in latest_digest:
                    path = call["path"]
                    visible[path, latest_digest[path]].update(source_lines(observation["result"]["output"]))
            elif text.startswith('{"source_view":'):
                for entry in json.loads(text)["source_view"]:
                    path = entry["path"]
                    visible[path, latest_digest[path]].update(source_lines(entry["source"]))
    return visible


def analyze(case, requests, require_original_length):
    events = [json.loads(line) for line in (case / "events.jsonl").read_text().splitlines()]
    visible = None
    history = defaultdict(set)
    calls, latest_digest, pending = {}, {}, {}
    stats = Counter()
    examples = []
    request_seq = None
    for event in events:
        match event["kind"]:
            case "model_started":
                request_seq = event["seq"]
                path = requests / f"{request_seq}.json"
                wire = path.read_bytes()
                if require_original_length:
                    assert len(wire) == event["input_bytes"]
                stats["wire_requests"] += 1
                stats["wire_bytes"] += len(wire)
                visible = visible_lines(json.loads(wire), calls, latest_digest)
                stats["byte_length_matches"] += len(wire) == event["input_bytes"]
            case "tool_started":
                intent = event["intent"]
                if isinstance(intent["effect"], dict) and "files" in intent["effect"]:
                    break
                pending[intent["execution_id"]] = intent
            case "tool_finished":
                intent = pending.pop(event["execution_id"])
                call, result = intent["call"], event["result"]
                digest = result.get("file_read_sha256")
                if call["tool"] != "read_file" or result["status"] != "ok" or not digest:
                    continue
                path, source = call["path"], source_lines(result["output"])
                if not source:
                    continue
                key = path, digest
                assert path not in latest_digest or latest_digest[path] == digest
                latest_digest[path] = digest
                if intent.get("replay"):
                    calls[intent["replay"]["call"]["call_id"]] = key
                repeated = source & history[key]
                already_visible = source & visible[key]
                assert already_visible <= repeated
                stats["reads"] += 1
                stats["lines_returned"] += len(source)
                stats["lines_already_observed"] += len(repeated)
                stats["lines_already_visible_in_request"] += len(already_visible)
                if repeated == source:
                    stats["fully_previously_observed_reads"] += 1
                    stats["fully_visible_reads"] += already_visible == source
                    if already_visible != source:
                        stats["fully_repeated_reads_restoring_missing_lines"] += 1
                    examples.append({
                        "request_seq": request_seq,
                        "tool_result_seq": event["seq"],
                        "path": path,
                        "returned_lines": len(source),
                        "previously_visible_lines": len(already_visible),
                    })
                history[key].update(source)
    return {"label": case.name, **stats, "historical_repeat_examples": examples}


if __name__ == "__main__":
    source, requests = (Path(arg) for arg in sys.argv[1:3])
    require_original_length = "--allow-changed-length" not in sys.argv[3:]
    results = [
        analyze(source / path.name, path, require_original_length)
        for path in sorted(requests.iterdir()) if path.is_dir()
    ]
    print(json.dumps(results, indent=2))
