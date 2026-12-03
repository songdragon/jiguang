#!/usr/bin/env python3
"""Capture the first Flash repair request from the frozen syntax failure."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
ROOT = TASKS.parents[1]


def load(name, path):
    spec = spec_from_file_location(name, path)
    module = module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


checkpoint = load("flash_checkpoint", TASKS / "JG-0156-flash-repair-output/evidence/checkpoint.py")
protocol = load("protocol_fixture", ROOT / "evals/recover.py")
TEST = "crates/jiguang-cli/tests/search_preview.rs"


def trial(binary, directory):
    task_id = checkpoint.prepare(directory, after_repair=True)
    cli = [binary, "--workspace", directory / "workspace", "--data-dir", directory / "state"]
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_REPLAY_API_KEY"] = "loopback"
    with protocol.ProtocolFixture(thinking="enabled") as server:
        server.outputs = [[protocol.call("request_input", "captured", message="Captured request.")]]
        command = [*cli, "resume", task_id, "--provider", "deepseek", "--model", "deepseek-flash",
                   "--protocol", "messages", "--thinking", "enabled", "--endpoint", server.endpoint("messages"),
                   "--api-key-env", "JG_REPLAY_API_KEY", "--profile", "deepseek-flash-messages-v19",
                   "--max-tokens", "24000", "--max-steps", "1", "--max-tools", "46",
                   "--max-input-bytes", "32000", "--max-output-tokens", "4000"]
        with (directory / "run.log").open("x") as log:
            subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=120)
        (wire, size), = server.requests
    events = [json.loads(row) for row in subprocess.check_output(
        [*cli, "status", task_id, "--events", "--after", "64"], env=env, text=True).splitlines()]
    text = [
        block["text"]
        for message in wire["messages"]
        for block in message["content"]
        if block.get("type") == "text"
    ]
    facts, = [json.loads(block) for block in text if block.startswith("{") and "diagnostic_line" in block]
    observed = facts["source_observation"]["untrusted_source"]
    reads = [row["intent"]["call"] for row in events if row["kind"] == "tool_started"]
    assert all(call["tool"] == "read_file" for call in reads), reads
    return {
        "encoded_bytes": size,
        "diagnostic_line": facts["diagnostic_line"],
        "diagnostic": facts["untrusted_diagnostic"],
        "nearby_function_in_source": "fn excerpt_without_marker" in observed,
        "nearby_test_boundary_in_source": "fn search_keeps_literal_visible_on_long_lines" in observed,
        "fixture_example_in_request": bool(facts.get("integration_example") or facts.get("observed_fake_fixture")),
        "reads": reads,
        "outcome": events[-1]["report"]["outcome"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    before = trial(args.before, args.out / "before")
    after = trial(args.after, args.out / "after")
    assert before["diagnostic_line"] == 274 and not before["nearby_function_in_source"], before
    assert after["diagnostic_line"] == 120 and after["nearby_function_in_source"], after
    assert after["nearby_test_boundary_in_source"] and not after["fixture_example_in_request"], after
    assert after["reads"] == [{"tool": "read_file", "path": TEST, "start_line": 118, "end_line": 142}], after
    print(json.dumps({"before": before, "after": after}, indent=2))


if __name__ == "__main__":
    main()
