#!/usr/bin/env python3
"""Replay wire requests against saved Flash and GLM acceptance failures without calling a provider."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0140-verification-context/evidence"))
from replay import BINDINGS, ProtocolFixture, body_text, call, migration


def capture(binary, work, checkpoint, out, case):
    out.mkdir()
    frozen = (checkpoint / "judge/candidate.diff").read_bytes()
    assert migration.paths_and_patch(work)[1].encode() == frozen
    shutil.copytree(checkpoint / "state", out / "state")
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG_SOURCE_REPLAY_KEY"] = "loopback"
    cli = [binary, "--workspace", work, "--data-dir", out / "state"]
    provider, protocol, model, profile, options = BINDINGS[case]
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "capture", message="Request captured.")]]
        command = [*cli, "resume", "--provider", provider, "--protocol", protocol,
                   "--model", model, "--profile", profile, "--endpoint", fixture.endpoint(protocol),
                   *options, "--api-key-env", "JG_SOURCE_REPLAY_KEY", "--max-runs", "1",
                   "--max-steps", "1", "--max-tokens", "50000", "--max-output-tokens", "26000"]
        with (out / "run.log").open("x") as log:
            subprocess.run(command, env=env, cwd=work, stdout=log, stderr=subprocess.STDOUT, timeout=50)
    assert migration.paths_and_patch(work)[1].encode() == frozen
    assert len(fixture.requests) == 1, (out / "run.log").read_text()
    request, wire_bytes = fixture.requests[0]
    (out / "request.json").write_text(json.dumps(request, ensure_ascii=False))
    body = body_text(request)
    rows = [json.loads(line) for line in body.splitlines() if line.startswith("{")]
    views = next((row["source_view"] for row in rows if "source_view" in row), [])
    events = [json.loads(line) for line in subprocess.check_output(
        [*cli, "status", "--events"], cwd=work, env=env).splitlines()]
    run = [event for event in events if event["run_id"] == events[-1]["run_id"]]
    first_request = next(event["seq"] for event in run if event["kind"] == "model_started")
    prepared = [event["intent"]["call"] for event in run if event["kind"] == "tool_started"
                and event["seq"] < first_request]
    return dict(input_bytes=wire_bytes, tools=[tool["name"] for tool in request.get("tools", [])],
                pre_model_tools=prepared,
                source={row["path"]: dict(version_id=row["version_id"],
                                         sha256_available="expected_sha256" in row,
                                         lines=[int(line.split(" | ", 1)[0])
                                                for line in row["source"].splitlines()])
                        for row in views},
                thinking=request.get("thinking", {}).get("type"),
                edit_guidance="Make the next required implementation change in this turn" in body)


def compare(args, case):
    return {label: capture(binary, args.matrix / case / "workspace", args.checkpoints / case,
                           args.out / f"{label}-{case}", case)
            for label, binary in (("baseline", args.baseline), ("candidate", args.candidate))}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "checkpoints", "matrix", "out"):
        parser.add_argument(f"--{name}", type=lambda arg: Path(arg).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    cases = ("deepseek-search", "glm-search")
    with ThreadPoolExecutor(max_workers=len(cases)) as pool:
        evidence = dict(zip(cases, pool.map(lambda case: compare(args, case), cases)))
    report = dict(baseline_sha256=hashlib.sha256(args.baseline.read_bytes()).hexdigest(),
                  candidate_sha256=hashlib.sha256(args.candidate.read_bytes()).hexdigest(), cases=evidence)
    print(json.dumps(report, indent=2))
    flash, glm = (evidence[case]["candidate"] for case in cases)
    path = "crates/jiguang-platform/src/tools.rs"
    description = "crates/jiguang-core/src/tool_specs.rs"
    assert set(flash["tools"]) == {"edit_file", "request_input"}, flash
    assert flash["thinking"] == "disabled" and flash["edit_guidance"], flash
    assert {20, 33, 520} <= set(flash["source"][path]["lines"]), flash
    assert any(row["path"] == path for row in flash["pre_model_tools"]), flash
    assert set(glm["tools"]) == {"apply_patch", "request_input"}, glm
    assert 26 in glm["source"][description]["lines"] and 444 in glm["source"][path]["lines"], glm
    assert glm["source"][description]["sha256_available"] and glm["source"][path]["sha256_available"], glm
    assert any(row["path"] == description for row in glm["pre_model_tools"]), glm


if __name__ == "__main__":
    main()
