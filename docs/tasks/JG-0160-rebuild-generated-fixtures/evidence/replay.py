#!/usr/bin/env python3
"""Compare Flash's scoped replacement on the recorded failed regression."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
EVIDENCE = Path(__file__).resolve().parent
TASKS = EVIDENCE.parents[1]
source = TASKS / "JG-0157-compiler-opening-anchor/evidence/replay.py"
spec = spec_from_file_location("flash_replay", source)
prior = module_from_spec(spec)
spec.loader.exec_module(prior)


def prepare(directory, target=None):
    original = prior.checkpoint
    continuation = original.continuation
    continuation.prior.bench.prepare("search", directory)
    if target:
        (directory / "target").symlink_to(target.resolve(), target_is_directory=True)
    repaired = source.parent
    subprocess.run(["git", "apply", repaired / "candidate.diff"], cwd=directory / "workspace", check=True)
    archives = (original.ARCHIVE, original.REPAIR, repaired)
    raw = "\n".join((archive / "events.jsonl").read_text().rstrip() for archive in archives)
    events = list(map(json.loads, raw.splitlines()))
    assert [event["seq"] for event in events] == list(range(1, 78))
    for old in (original.OLD_ROOT, "/private/tmp/jg159/flash", "/private/tmp/jg160/flash"):
        raw = raw.replace(old, str(directory))
    raw = (raw.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(prior.ROOT))
              .replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable))
    tape = directory / "seed.jsonl"
    tape.write_text(raw + "\n")
    continuation.install_cli_checkpoint(directory, tape)
    return events[-1]["task_id"]


def trial(binary, directory):
    task = prepare(directory)
    cli = [binary, "--workspace", directory / "workspace", "--data-dir", directory / "state"]
    protocol = prior.protocol
    with protocol.ProtocolFixture(thinking="enabled") as server:
        server.outputs = [[protocol.call("request_input", "capture", message="Captured request.")]]
        command = [*cli, "resume", task, "--provider", "deepseek", "--model", "deepseek-flash",
                   "--protocol", "messages", "--thinking", "enabled", "--endpoint", server.endpoint("messages"),
                   "--api-key-env", "JG_REPLAY_API_KEY", "--profile", "deepseek-flash-messages-v19",
                   "--max-tokens", "24000", "--max-steps", "1", "--max-tools", "46",
                   "--max-input-bytes", "32000", "--max-output-tokens", "3600"]
        env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
        env["JG_REPLAY_API_KEY"] = "loopback"
        with (directory / "run.log").open("x") as log:
            subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=120)
        (wire, size), = server.requests
    events = [json.loads(row) for row in subprocess.check_output(
        [*cli, "status", task, "--events", "--after", "77"], env=env, text=True).splitlines()]
    text = "\n".join(block["text"] for message in wire["messages"] for block in message["content"]
                     if block.get("type") == "text")
    return {
        "bytes": size,
        "settings": wire.get("thinking"),
        "tools": {tool["name"]: tool["input_schema"] for tool in wire.get("tools", [])},
        "reads": [row["intent"]["call"] for row in events if row["kind"] == "tool_started"],
        "fixture_contract": "workspace_setup_argv" in text and "status_event_examples" in text,
        "old_compiler_failure": "cannot find macro" in text,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "out"):
        parser.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    before, after = (trial(binary, args.out / label) for label, binary in (
        ("before", args.before), ("after", args.after)))
    assert "edit_file" in before["tools"], before
    assert list(after["tools"]) == ["edit_lines"] and after["fixture_contract"], after
    scope = after["tools"]["edit_lines"]["properties"]
    lines = (args.out / "after/workspace" / prior.TEST).read_text().splitlines()
    assert scope["start_line"]["enum"] == [1] and scope["end_line"]["enum"] == [len(lines)], scope
    assert after["reads"][0] == {"tool": "read_file", "path": prior.TEST, "start_line": 1, "end_line": 400}
    assert after["bytes"] < before["bytes"], (before["bytes"], after["bytes"])
    print(json.dumps({"before": before, "after": after}, indent=2))


if __name__ == "__main__":
    main()
