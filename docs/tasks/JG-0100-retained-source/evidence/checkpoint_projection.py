#!/usr/bin/env python3
"""Check two previous official checkpoints through local protocol fixtures."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "evals"))
from recover import ProtocolFixture, call

TASKS = ROOT / "docs/tasks"
sys.path.insert(0, str(TASKS / "JG-0073-blind-self-development/evidence"))
from grade import migration


def resume(binary, checkpoint, workspace, out, protocol, fixture, *, profile=None,
           max_tokens=100000, extra_flags=()):
    out.mkdir(mode=0o700)
    prior = json.loads((checkpoint / "status.json").read_bytes())
    _, patch = migration.paths_and_patch(workspace)
    assert patch.encode() == (checkpoint / "judge/candidate.diff").read_bytes()
    shutil.copytree(checkpoint / "state", out / "state")
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JIGUANG_REPLAY_KEY"] = "local-fixture-credential"
    prefix = [binary, "--workspace", workspace, "--data-dir", out / "state"]
    status = json.loads(subprocess.check_output([*prefix, "status", "--json"], env=env))
    assert status["run"]["id"] == prior["run"]["id"]
    assert status["report"] == prior["report"]
    profile = profile or ("deepseek-flash-messages-v17" if protocol == "messages"
                          else "openai-responses-v8")
    binding = (["--provider", "deepseek", "--protocol", "messages", "--model", "deepseek-flash"]
               if protocol == "messages" else ["--model", "gpt-6.2-sol"])
    command = [*prefix, "resume", *binding, "--profile", profile,
               "--endpoint", fixture.endpoint(protocol), "--api-key-env", "JIGUANG_REPLAY_KEY",
               "--max-tokens", str(max_tokens), "--max-input-bytes", "32000", "--request-timeout", "5",
               "--max-runs", "1", *extra_flags]
    with (out / "replay.log").open("x") as log:
        result = subprocess.run(command, env=env, cwd=workspace, stdout=log,
                                stderr=subprocess.STDOUT, timeout=35)
    assert result.returncode == 1
    assert not fixture.outputs
    _, after = migration.paths_and_patch(workspace)
    assert after == patch
    lines = subprocess.check_output([*prefix, "status", "--events"], env=env).splitlines()
    return [json.loads(line) for line in lines]


def flash(binary, checkpoint, workspace, out):
    recorded = json.loads((Path(__file__).resolve().parents[2] /
                           "JG-0099-bounded-inspection/evidence/flash-returned-actions.json").read_bytes())
    proposals = recorded["flash-v16"][-1]["actions"]
    with ProtocolFixture() as fixture:
        fixture.outputs = [
            [call(row["tool"], f"old-proposal-{i}", **{k: v for k, v in row.items() if k != "tool"})
             for i, row in enumerate(proposals)],
            [call("request_input", "stop", message="Checkpoint projection recorded.")],
        ]
        ledger = resume(binary, checkpoint, workspace, out, "messages", fixture)
    assert len(fixture.requests) == 2
    source = [entry for message in fixture.requests[-1][0]["messages"]
              for block in message["content"] if block["type"] == "text"
              for entry in json_source_view(block["text"])]
    sqlite = next(item for item in source if item["path"].endswith("/sqlite.rs"))
    assert "136 |     fn read(&self," in sqlite["source"]
    started = [e["intent"]["call"] for e in ledger
               if e["kind"] == "tool_started" and e["run_id"] == ledger[-1]["run_id"]]
    assert len(started) == 1 and started[0]["path"] == sqlite["path"]
    assert started[0]["start_line"] == 89 and started[0]["end_line"] == 184
    return {"executed_read": started[0], "file_version": sqlite["version_id"],
            "read_signature_visible": True, "replay_request_bytes": [n for _, n in fixture.requests]}


def json_source_view(text):
    if not text.startswith('{"source_view":'):
        return []
    return json.loads(text)["source_view"]


def gpt(binary, checkpoint, workspace, out):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Checkpoint projection recorded.")]]
        resume(binary, checkpoint, workspace, out, "responses", fixture)
    assert len(fixture.requests) == 1
    request, size = fixture.requests[0]
    marker = "Observed sibling test source (untrusted), crates/jiguang-cli/tests/completion_contract.rs:"
    evidence = next(row["content"] for row in request["input"] if marker in row.get("content", ""))
    example = evidence.split(marker, 1)[1].split("Use this exact workspace-relative tool path", 1)[0]
    assert "--fake-script" in example
    assert '"action":"tool"' in example
    assert '["status", "--events"]' in example
    assert evidence.count(marker) == 1
    return {"fake_script_argv": True, "fake_action_shape": True, "status_events_argv": True,
            "sibling_excerpt_count": 1, "replay_request_bytes": size}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=("flash", "gpt"), required=True)
    for name in ("binary", "checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    check = {"flash": flash, "gpt": gpt}[args.case]
    report = check(args.binary, args.checkpoint, args.workspace, args.out)
    (args.out / "projection.json").write_text(json.dumps(report, indent=2) + "\n")
