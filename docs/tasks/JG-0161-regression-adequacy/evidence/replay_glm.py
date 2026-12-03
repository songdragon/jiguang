#!/usr/bin/env python3
"""Capture old and new GLM requests on the same two-panic checkpoint."""

import argparse
import json
import os
from pathlib import Path
import subprocess

from checkpoint import ROOT, load, prepare

fixture = load("protocol_fixture", ROOT / "evals/recover.py")


def trial(binary, directory):
    task = prepare("glm", directory)
    cli = [binary, "--workspace", directory / "workspace", "--data-dir", directory / "state"]
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_REPLAY_API_KEY"] = "loopback"
    with fixture.ProtocolFixture() as server:
        server.outputs = [[fixture.call("request_input", "capture", message="Captured request.")]]
        command = [*cli, "resume", task, "--provider", "anthropic", "--model", "glm-5.4",
                   "--protocol", "messages", "--endpoint", server.endpoint("messages"),
                   "--api-key-env", "JG_REPLAY_API_KEY", "--profile", "baseline",
                   "--max-tokens", "32000", "--max-steps", "1", "--max-tools", "20",
                   "--max-input-bytes", "32000", "--max-output-tokens", "3000",
                   "--input", "Finish the existing registered regression."]
        with (directory / "run.log").open("x") as log:
            subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=140)
        (wire, size), = server.requests
    events = list(map(json.loads, subprocess.check_output(
        [*cli, "status", task, "--events", "--after", "147"], env=env, text=True).splitlines()))
    blocks = [block["text"] for message in wire["messages"] for block in message["content"]
              if block.get("type") == "text"]
    focused = next((json.loads(block) for block in blocks if block.startswith("{")
                    and "runtime_failure_excerpts_untrusted" in block), {})
    text = "\n".join(blocks)
    return {
        "encoded_bytes": size,
        "tools": [tool["name"] for tool in wire.get("tools", [])],
        "resolved_sites": [line for line, _ in focused.get("runtime_failure_excerpts_untrusted", [])],
        "quality_sites": [line for line, _ in focused.get("quality_diagnostics", [])],
        "fixture_construction_visible": "the needle is here" in text and "needle{}{}needle" in text,
        "length_diagnostic_visible": "Matches: 4." in text,
        "long_literal_assertion_visible": "text.chars().all" in text,
        "fixture_row_assertions_visible": all(name in text for name in ("suffix_only", "prefix_only")),
        "source_reads": [row["intent"]["call"] for row in events if row["kind"] == "tool_started"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "out"):
        parser.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    before = trial(args.before, args.out / "before")
    after = trial(args.after, args.out / "after")
    assert before["resolved_sites"] == [], before
    assert after["resolved_sites"] == [184, 123] and after["quality_sites"] == [92, 108], after
    assert set(after["tools"]) == {"edit_file", "request_input"}, after
    assert all(after[name] for name in ("fixture_construction_visible", "length_diagnostic_visible",
                                       "long_literal_assertion_visible")), after
    assert after["encoded_bytes"] < before["encoded_bytes"], (before["encoded_bytes"], after["encoded_bytes"])
    print(json.dumps({"before": before, "after": after}, indent=2))


if __name__ == "__main__":
    main()
