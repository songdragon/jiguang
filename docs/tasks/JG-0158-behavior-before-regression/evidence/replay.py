#!/usr/bin/env python3
"""Compare GLM's first post-description request on the same saved search patch."""

import argparse
import json
import os
import re
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
EVIDENCE = Path(__file__).resolve().parent
sys.path.insert(0, str(EVIDENCE.parents[1] / "JG-0157-compiler-opening-anchor/evidence"))
import replay as shared

ORIGINAL = shared.TASKS / "JG-0152-action-and-fixture-evidence/evidence/official/glm-search"
AFTER_DESCRIPTION = shared.TASKS / "JG-0154-review-finding-continuation/evidence/support-official/glm"
IMPLEMENTATION = "crates/jiguang-platform/src/tools.rs"


def prepare(directory, target=None, followup=False):
    checkpoint = shared.checkpoint.continuation
    checkpoint.prior.bench.prepare("search", directory)
    if target:
        (directory / "target").symlink_to(target.resolve(), target_is_directory=True)
    results = (EVIDENCE if followup else AFTER_DESCRIPTION)
    subprocess.run(["git", "apply", results / "candidate.diff"], cwd=directory / "workspace", check=True)
    sources = [ORIGINAL, AFTER_DESCRIPTION]
    if followup:
        sources.append(EVIDENCE)
    events = "\n".join((source / "events.jsonl").read_text().rstrip() for source in sources)
    rows = list(map(json.loads, events.splitlines()))
    assert [row["seq"] for row in rows] == list(range(1, rows[-1]["seq"] + 1))
    for old in ("/private/tmp/jg152/official/glm-search", "/private/tmp/jg158/glm",
                "/private/tmp/jg160/glm", "/private/tmp/jg160/glm-versioned",
                "/private/tmp/jg160/glm-replay-complete/recorded"):
        events = re.sub(re.escape(old) + r'(?=/|"|\n)', lambda _: str(directory), events)
    events = (events.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(shared.ROOT))
                    .replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable))
    tape = directory / "seed.jsonl"
    tape.write_text(events + "\n")
    checkpoint.install_cli_checkpoint(directory, tape)
    return rows[-1]["task_id"]


def trial(binary, directory, proposal=None, target=None):
    task_id = prepare(directory, target)
    cli = [binary, "--workspace", directory / "workspace", "--data-dir", directory / "state"]
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_REPLAY_API_KEY"] = "loopback"
    with shared.protocol.ProtocolFixture() as server:
        if proposal is None:
            server.outputs = [[shared.protocol.call("request_input", "captured", message="Captured request.")]]
        else:
            server.outputs = [[shared.protocol.call("edit_file", "recorded-edit",
                                                     **{name: value for name, value in proposal.items() if name != "tool"})]]
        command = [*cli, "resume", task_id, "--provider", "anthropic", "--model", "glm-5.4",
                   "--protocol", "messages", "--endpoint", server.endpoint("messages"),
                   "--api-key-env", "JG_REPLAY_API_KEY", "--profile", "baseline",
                   "--max-tokens", "32000", "--max-steps", "1", "--max-tools", "15",
                   "--max-input-bytes", "32000", "--max-output-tokens", "3000"]
        with (directory / "run.log").open("x") as log:
            subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=140)
        (wire, size), = server.requests
    received = [
        block["text"] for message in wire["messages"] for block in message["content"]
        if block.get("type") == "text"
    ]
    events = [json.loads(row) for row in subprocess.check_output(
        [*cli, "status", task_id, "--events", "--after", "62"], env=env, text=True).splitlines()]
    facts = next((json.loads(block) for block in received
                  if block.startswith("{") and '"implementation_path"' in block), None)
    return {
        "encoded_bytes": size,
        "focused": facts is not None,
        "behavior_failure": facts.get("failed_behavior_output_untrusted") if facts else None,
        "declared_future_regression": facts.get("registered_test_to_create_after_implementation") if facts else None,
        "implementation_declaration_visible": any("fn search(" in block for block in received),
        "implementation_branch_visible": any("preview(line, 512)" in block for block in received),
        "reads": [row["intent"]["call"] for row in events if row["kind"] == "tool_started"
                  and row["intent"]["call"]["tool"] == "read_file"],
        "writes": [row["intent"]["call"]["tool"] for row in events if row["kind"] == "tool_started"
                   and row["intent"]["call"]["tool"] in ("apply_patch", "edit_file")],
        "checks": [(row["result"]["verification_evidence"]["criterion_id"],
                    row["result"]["verification_evidence"]["exit_code"])
                   for row in events if row["kind"] == "tool_finished"
                   and row["result"].get("verification_evidence")],
        "allowed_tools": [tool["name"] for tool in wire.get("tools", [])],
        "outcome": events[-1]["report"]["outcome"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--recorded-action", action="store_true")
    parser.add_argument("--target", type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    before = trial(args.before, args.out / "before")
    after = trial(args.after, args.out / "after")
    assert not before["focused"], before
    assert after["focused"] and after["implementation_declaration_visible"] and after["implementation_branch_visible"], after
    assert "matching literal was omitted" in after["behavior_failure"], after
    assert after["declared_future_regression"] == "crates/jiguang-cli/tests/search_preview.rs", after
    assert after["reads"] == [{"tool": "read_file", "path": IMPLEMENTATION, "start_line": 399, "end_line": 478}], after
    assert set(after["allowed_tools"]) == {"edit_file", "request_input"}, after
    result = {"before": before, "after": after}
    if args.recorded_action:
        rows = map(json.loads, (EVIDENCE / "versioned-rejected-events.jsonl").read_text().splitlines())
        proposal, = [row["intent"]["call"] for row in rows if row["kind"] == "tool_started"
                     and row["intent"]["call"]["tool"] == "edit_file"]
        replayed = trial(args.after, args.out / "recorded", proposal, args.target)
        assert replayed["writes"] == ["apply_patch"], replayed
        assert ("behavior", 0) in replayed["checks"], replayed
        result["recorded_action"] = replayed
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
