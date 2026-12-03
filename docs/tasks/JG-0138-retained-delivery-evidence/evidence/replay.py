#!/usr/bin/env python3
"""Compare the exact wire requests on two settled official checkpoints."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call
from checkpoint_projection import migration

ENTRY = "crates/jiguang-cli/src/inspection.rs"


def capture(binary, checkpoint, workspace, out, subject, byte_limit=32000):
    protocol, profile, caps = (
        ("responses", "openai-responses-v9", ("--max-output-tokens", "5000"))
        if subject == "events" else
        ("messages", "deepseek-flash-messages-v19",
         ("--thinking", "enabled", "--max-output-tokens", "3500"))
    )
    out.mkdir()
    _, frozen = migration.paths_and_patch(workspace)
    assert frozen.encode() == (checkpoint / "judge/candidate.diff").read_bytes()
    shutil.copytree(checkpoint / "state", out / "state")
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG_DELIVERY_REPLAY_KEY"] = "loopback"
    cli = [binary, "--workspace", workspace, "--data-dir", out / "state"]
    binding = (["--provider", "openai", "--model", "gpt-6.2-sol"] if subject == "events" else
               ["--provider", "deepseek", "--protocol", "messages", "--model", "deepseek-flash"])
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Archive request projection.")]]
        command = [*cli, "resume", *binding, "--profile", profile, "--endpoint", fixture.endpoint(protocol),
                   "--api-key-env", "JG_DELIVERY_REPLAY_KEY", "--max-runs", "1",
                   "--max-tokens", "50000", "--max-input-bytes", str(byte_limit), *caps]
        with (out / "replay.log").open("x") as log:
            result = subprocess.run(command, cwd=workspace, env=env, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=60)
    assert result.returncode == 1 and not fixture.outputs, (out / "replay.log").read_text()
    assert migration.paths_and_patch(workspace)[1] == frozen
    rows = [json.loads(line) for line in subprocess.check_output(
        [*cli, "status", "--events"], cwd=workspace, env=env).splitlines()]
    assert len(fixture.requests) == 1
    request, length = fixture.requests[0]
    marker = "current_behavior_and_cli_source" if subject == "events" else "example_from_earlier_read"
    facts = next(json.loads(row) for row in body_text(request).splitlines()
                 if row.startswith("{") and f'"{marker}"' in row)
    current = [row for row in rows if row["run_id"] == rows[-1]["run_id"]]
    assert current[-1]["report"]["outcome"] == "needs_input"
    result = {"input_bytes": length}
    if subject == "events":
        result["source_lines"] = sorted({int(line) for source in facts[marker]["source"]
                                         if source["path"] == ENTRY
                                         for line in re.findall(r"^(\d+) \| ", source["untrusted_source"],
                                                                re.MULTILINE)})
        result["retained_diagnostic"] = "E0027" in facts[marker]["failure"]
    else:
        result["goal"] = facts["task"]["goal"]
        result["example"] = facts["example_from_earlier_read"]
        result["project_instructions"] = facts["project_instructions"]
        result["tools"] = [tool["name"] for tool in request["tools"]]
        result["estimated_input_tokens"] = (length + 1) // 2 + 128
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "gpt-checkpoint", "flash-checkpoint", "matrix", "out"):
        p.add_argument(f"--{name}", required=True, type=lambda s: Path(s).resolve())
    args = p.parse_args()
    args.out.mkdir()
    gpt = args.matrix / "openai-events/workspace"
    flash = args.matrix / "deepseek-search/workspace"
    results = {}
    floor, remaining = 2048, 5456
    compatible_byte_limit = (remaining - floor - 128) * 2
    for label, binary in (("baseline", args.baseline), ("candidate", args.candidate)):
        with binary.open("rb") as source:
            sha = hashlib.file_digest(source, "sha256").hexdigest()
        results[label] = {"binary_sha256": sha,
                          "events": capture(binary, args.gpt_checkpoint, gpt,
                                            args.out / f"{label}-gpt", "events"),
                          "search": capture(binary, args.flash_checkpoint, flash,
                                            args.out / f"{label}-flash", "search",
                                            compatible_byte_limit if label == "candidate" else 32000)}
    old, new = results["baseline"], results["candidate"]
    assert old["events"]["retained_diagnostic"] and new["events"]["retained_diagnostic"]
    extra = set(new["events"]["source_lines"]) - set(old["events"]["source_lines"])
    assert extra and max(extra) >= 65, extra
    task_goal = json.loads((args.flash_checkpoint / "status.json").read_text())["task"]["goal"]
    assert old["search"]["goal"] == task_goal
    assert new["search"]["goal"] == task_goal.split("\nRegistered checks:\n")[0].rstrip()
    assert old["search"]["example"] and new["search"]["example"]
    assert {x["path"] for x in old["search"]["example"]} == {x["path"] for x in new["search"]["example"]}
    assert len(json.dumps(new["search"]["example"])) < len(json.dumps(old["search"]["example"]))
    assert old["search"]["project_instructions"] == new["search"]["project_instructions"]
    assert old["search"]["tools"] == new["search"]["tools"] == ["create_file"]
    assert old["search"]["estimated_input_tokens"] + floor > remaining
    assert new["search"]["estimated_input_tokens"] + floor <= remaining
    for result in (old, new):
        result["search"].pop("goal")
        result["search"].pop("example")
        result["search"].pop("project_instructions")
    results["additional_gpt_inspection_lines"] = sorted(extra)
    results["flash_remaining_tokens"] = remaining
    results["flash_output_floor"] = floor
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
