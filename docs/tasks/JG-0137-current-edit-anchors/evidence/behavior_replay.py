#!/usr/bin/env python3
"""Replay the publicly failing official Flash patch with versioned behavior evidence."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from unittest.mock import patch

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0135-scoped-paths-and-bindings/evidence"))
import repair_replay

TARGET = "crates/jiguang-platform/src/tools.rs"


def replay(binary, work, reference, out, _subject):
    cli = [binary, "--workspace", work, "--data-dir", out / "state"]
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG_BEHAVIOR_REPLAY_KEY"] = "loopback"
    old = repair_replay.region((work / TARGET).read_text(), "fn preview_search_match(",
                               "pub struct WorkspaceTools")
    new = repair_replay.region((reference / TARGET).read_text(), "fn preview_search_match(",
                               "fn preview(text:")
    assert old != new
    with repair_replay.ProtocolFixture() as fixture:
        fixture.outputs = [[repair_replay.call("request_input", "stop",
                                               message="Archive verified fixture.")]]

        def propose():
            body = repair_replay.body_text(fixture.requests[0][0])
            facts = next(json.loads(row) for row in body.splitlines()
                         if row.startswith("{") and '"source_observation"' in row)
            assert "AssertionError" in facts["untrusted_diagnostic"], facts
            observed = facts["source_observation"]
            text = "\n".join(line.split(" | ", 1)[1]
                             for line in observed["untrusted_source"].splitlines())
            assert old.rstrip() in text, text
            edit = repair_replay.call("edit_file", "correct-byte-window", path=TARGET,
                                      version_id=observed["version_id"],
                                      edits=[{"old": old, "new": new}])
            fixture.outputs.insert(0, [edit])

        fixture.on_first = propose
        command = [*cli, "resume", "--provider", "deepseek", "--protocol", "messages",
                   "--model", "deepseek-flash", "--thinking", "enabled", "--profile",
                   "deepseek-flash-messages-v19", "--endpoint", fixture.endpoint("messages"),
                   "--api-key-env", "JG_BEHAVIOR_REPLAY_KEY", "--max-runs", "1", "--max-tokens",
                   "65000", "--max-output-tokens", "5000", "--max-input-bytes", "32000"]
        with (out / "run.log").open("x") as log:
            result = subprocess.run(command, cwd=work, env=env, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=150)
        assert result.returncode == 1 and not fixture.outputs, (out / "run.log").read_text()
    rows = [json.loads(line) for line in subprocess.check_output(
        [*cli, "status", "--events"], env=env, cwd=work).splitlines()]
    current = [row for row in rows if row["run_id"] == rows[-1]["run_id"]]
    edits = [row for row in current if row["kind"] == "tool_started"
             and row["intent"]["call"]["tool"] == "edit_file"]
    assert len(edits) == 1
    proofs = [row["result"]["verification_evidence"] for row in current
              if row["seq"] > edits[0]["seq"] and row["kind"] == "tool_finished"
              and row["result"].get("verification_evidence")]
    assert [(proof["criterion_id"], proof["exit_code"]) for proof in proofs] == [("behavior", 0)]
    with binary.open("rb") as binary_file:
        sha = hashlib.file_digest(binary_file, "sha256").hexdigest()
    return {"binary_sha256": sha, "writes": 1, "checks": ["behavior"],
            "request_bytes": [size for _, size in fixture.requests]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "checkpoint", "workspace", "reference", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    with patch.object(repair_replay, "replay", replay):
        summary = repair_replay.run(args.binary, args.checkpoint, args.workspace,
                                    args.reference, args.out, "search")
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
