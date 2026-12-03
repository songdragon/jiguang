#!/usr/bin/env python3
"""Verify replayed anchors and apply both through the CLI in a separate local fixture."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, resume


TEST = Path("crates/jiguang-cli/tests/search_preview.rs")


def capture(args):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Record the offered anchors.")]]
        resume(args.binary, args.checkpoint, args.workspace, args.out / "projection",
               "messages", fixture, profile="deepseek-flash-messages-v19", max_tokens=15000)
    ((request, size),) = fixture.requests
    text = body_text(request)
    section = text.split("Distinct old fragments for repeated actions (untrusted)\n", 1)[1]
    section = section.split("\nObserved event handling example", 1)[0]
    return re.findall(r"Action at line (\d+)\n(.*?)(?=\nAction at line|\Z)", section, re.S), size


def verify_tool(args, anchors):
    base = args.out / "exercise"
    workspace = base / "workspace"
    fixture = workspace / TEST
    fixture.parent.mkdir(parents=True)
    initial = (args.workspace / TEST).read_bytes()
    fixture.write_bytes(initial)
    subprocess.run(["git", "-C", workspace, "init", "-q", "--template="], check=True)
    original = initial.decode()
    changed = original
    edits = []
    for line, raw in anchors:
        anchor = raw.rstrip("\n") + "\n"
        assert original.count(anchor) == 1, (line, anchor)
        assert '"pattern":needle' in anchor and '"scope":"workspace"' in anchor, anchor
        replacement = anchor.replace('"pattern":needle', '"query":needle').replace(',"scope":"workspace"', '')
        changed = changed.replace(anchor, replacement, 1)
        edits.append({"old": anchor, "new": replacement})
    assert len(edits) == 2 and '"pattern":needle' not in changed
    expected = base / "expected.rs"
    expected.write_text(changed)
    cli = [args.binary, "--workspace", workspace, "--data-dir", base / "state"]
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JIGUANG_REPLAY_KEY"] = "loopback-fixture"
    with ProtocolFixture() as server:
        finished = json.dumps({"outcome": "finish", "message": "Applied both distinct tool actions."})
        server.outputs = [
            [call("read_file", "read", path=str(TEST), start_line=1, end_line=240)],
            [call("edit_file", "edit", path=str(TEST), version_id=1, edits=edits)],
            [call("verify", "verify", criterion_id="check-1")],
            [{"type": "message", "content": [{"type": "output_text", "text": finished}]}],
        ]
        command = [*cli, "run", "Repair the two malformed fixture actions.", "--provider", "openai",
                   "--model", "gpt-6.2-sol", "--profile", "openai-responses-v9",
                   "--endpoint", server.endpoint("responses"), "--api-key-env", "JIGUANG_REPLAY_KEY",
                   "--max-tokens", "100000", "--verify", json.dumps(["cmp", str(TEST), str(expected)])]
        result = subprocess.run(command, capture_output=True, env=env, timeout=30)
    (base / "run.log").write_bytes(result.stdout + result.stderr)
    assert result.returncode == 0, (result.stdout, result.stderr)
    assert fixture.read_text() == changed
    assert (args.workspace / TEST).read_bytes() == initial
    ledger = [json.loads(row) for row in subprocess.check_output([*cli, "status", "--events"]).splitlines()]
    edits = [event for event in ledger if event["kind"] == "tool_started"
             and event["intent"]["call"]["tool"] == "edit_file"]
    assert len(edits) == 1 and len(edits[0]["intent"]["call"]["edits"]) == 2
    return {"edited_lines": [int(line) for line, _ in anchors], "one_edit_batch": True,
            "confirmed_replacements": 2, "paid_workspace_unchanged": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    anchors, size = capture(args)
    report = verify_tool(args, anchors)
    print(json.dumps(report | {"wire_bytes": size, "binary_sha256": sha256(args.binary.read_bytes()).hexdigest()},
                     indent=2))


if __name__ == "__main__":
    main()
