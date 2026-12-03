#!/usr/bin/env python3
"""Inspect the next GLM action after the real implementation passed verification."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
source = TASKS / "JG-0158-behavior-before-regression/evidence/replay.py"
spec = spec_from_file_location("glm_checkpoint", source)
prior = module_from_spec(spec)
spec.loader.exec_module(prior)
TEST = "crates/jiguang-cli/tests/search_preview.rs"


def trial(binary, directory):
    task = prior.prepare(directory, followup=True)
    cli = [binary, "--workspace", directory / "workspace", "--data-dir", directory / "state"]
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_REPLAY_API_KEY"] = "loopback"
    protocol = prior.shared.protocol
    with protocol.ProtocolFixture() as server:
        server.outputs = [[protocol.call("request_input", "capture", message="Captured request.")]]
        command = [*cli, "resume", task, "--provider", "anthropic", "--model", "glm-5.4",
                   "--protocol", "messages", "--endpoint", server.endpoint("messages"),
                   "--api-key-env", "JG_REPLAY_API_KEY", "--profile", "baseline",
                   "--max-tokens", "24000", "--max-steps", "1", "--max-tools", "15",
                   "--max-input-bytes", "32000", "--max-output-tokens", "3000",
                   "--input", "Continue the original task by completing the registered regression."]
        with (directory / "run.log").open("x") as log:
            subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=120)
        (wire, size), = server.requests
    rows = [json.loads(row) for row in subprocess.check_output(
        [*cli, "status", task, "--events", "--after", "87"], env=env, text=True).splitlines()]
    blocks = [block["text"] for message in wire["messages"] for block in message["content"]
              if block.get("type") == "text"]
    facts = next((json.loads(block) for block in blocks if block.startswith("{")
                  and '"example_from_earlier_read"' in block), {})
    return {
        "bytes": size,
        "tools": {tool["name"]: tool["input_schema"] for tool in wire.get("tools", [])},
        "preparation": [row["intent"]["call"] for row in rows if row["kind"] == "tool_started"],
        "example": facts.get("example_from_earlier_read"),
        "checks": facts.get("pending_checks"),
        "verified": facts.get("verified_checks"),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "out"):
        parser.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    before, after = (trial(binary, args.out / label) for label, binary in (
        ("before", args.before), ("after", args.after)))
    assert "create_file" not in before["tools"] or len(before["tools"]) > 1, before
    assert list(after["tools"]) == ["create_file"], after
    assert after["tools"]["create_file"]["properties"]["path"]["enum"] == [TEST]
    assert after["checks"] == ["regression"] and "behavior" in after["verified"] and "quality" in after["verified"]
    assert [item["tool"] for item in after["preparation"]] == ["list_files", "read_file"], after
    assert "--fake-script" in after["example"]["contract"] and "intent.execution_id" in after["example"]["contract"]
    print(json.dumps({"before": before, "after": after}, indent=2))


if __name__ == "__main__":
    main()
