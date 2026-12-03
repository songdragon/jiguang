#!/usr/bin/env python3
"""Replay the metered Flash checkpoint with an omitted source range."""

import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0100-retained-source/evidence"))
from checkpoint_projection import ProtocolFixture, call, json_source_view, resume
import recover


def metered_messages(original):
    # The fixture supplies metered responses so the same tight prompt budget
    # applies both before and after the restored read.
    def events(*args):
        for event in original(*args):
            if event["type"] == "message_start":
                event["message"]["usage"] = {"input_tokens": 400, "output_tokens": 0}
            if event["type"] == "message_delta":
                event["usage"] = {"output_tokens": 20}
            yield event
    return events


def sources(request):
    return [source for message in request["messages"] for block in message["content"]
            if block["type"] == "text" for source in json_source_view(block["text"])]


def run(binary, checkpoint, workspace, out):
    actions = json.loads((TASKS / "JG-0100-retained-source/evidence/flash-v17-actions.json").read_bytes())
    rejected = next(row["actions"] for row in actions if row["request_seq"] == 94)
    recover.messages_events = metered_messages(recover.messages_events)
    with ProtocolFixture() as fixture:
        fixture.outputs = [
            [call(row["tool"], f"recorded-{i}", **{k: v for k, v in row.items() if k != "tool"})
             for i, row in enumerate(rejected)],
            [call("request_input", "stop", message="The restored source has been recorded.")],
        ]
        ledger = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v18", max_tokens=17600,
                        extra_flags=("--max-output-tokens", "6000"))
    assert len(fixture.requests) == 2
    path = "crates/jiguang-cli/src/inspection.rs"
    before, after = (sources(request) for request, _ in fixture.requests)
    assert not any(item["path"] == path and item["source"] for item in before)
    restored = next(item for item in after if item["path"] == path)
    assert "1 | " in restored["source"] and "40 | " in restored["source"]
    started = [e["intent"]["call"] for e in ledger
               if e["kind"] == "tool_started" and e["run_id"] == ledger[-1]["run_id"]]
    assert started == [{"tool": "read_file", "path": path, "start_line": 1, "end_line": 40}]
    return {"before_visible": [item["path"] for item in before if item["source"]],
            "after_visible": [item["path"] for item in after if item["source"]],
            "restored_read": started[0], "version_id": restored["version_id"],
            "request_sizes": [size for _, size in fixture.requests]}


def compile_gate(binary, checkpoint, workspace, out):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="The compile diagnostic has been recorded.")]]
        ledger = resume(binary, checkpoint, workspace, out, "messages", fixture,
                        profile="deepseek-flash-messages-v18")
    rid = ledger[-1]["run_id"]
    rows = [event for event in ledger if event.get("run_id") == rid]
    check = next(event for event in rows if event["kind"] == "tool_started")
    assert check["intent"]["call"] == {"tool": "verify", "criterion_id": "compile"}
    proof = next(event for event in rows if event["kind"] == "tool_finished")
    assert proof["result"]["status"] == "error"
    assert "error[E0027]" in proof["result"]["output"]
    assert "run_id" in proof["result"]["output"] and "limit" in proof["result"]["output"]
    model = next(event for event in rows if event["kind"] == "model_started")
    assert proof["seq"] < model["seq"]
    assert len(fixture.requests) == 1
    wire = json.dumps(fixture.requests[0][0])
    assert "error[E0027]" in wire and "run_id" in wire and "limit" in wire
    return {"criterion": "compile", "diagnostic": "E0027", "fields": ["run_id", "limit"],
            "finished_before_model": proof["seq"] < model["seq"], "request_bytes": fixture.requests[0][1]}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", choices=("restore", "compile"), default="restore")
    for name in ("binary", "checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    check = {"restore": run, "compile": compile_gate}[args.check]
    report = check(args.binary, args.checkpoint, args.workspace, args.out)
    (args.out / "projection.json").write_text(json.dumps(report, indent=2) + "\n")
