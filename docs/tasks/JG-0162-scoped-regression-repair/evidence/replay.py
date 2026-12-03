#!/usr/bin/env python3
"""Exercise the explicit regression repair on the frozen Flash search candidate."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
source = Path(__file__).resolve().parents[2] / "JG-0161-regression-adequacy/evidence/checkpoint.py"
spec = spec_from_file_location("checkpoint", source)
checkpoint = module_from_spec(spec)
spec.loader.exec_module(checkpoint)
fixture = checkpoint.load("protocol_fixture", checkpoint.ROOT / "evals/recover.py")
TEST = "crates/jiguang-cli/tests/search_preview.rs"
REASON = "The current short-line test passed against the original broken implementation."


def trial(binary, directory, mode):
    task = checkpoint.prepare("flash", directory)
    cli = [binary, "--workspace", directory / "workspace", "--data-dir", directory / "state"]
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_REPLAY_API_KEY"] = "loopback"
    if mode == "stale":
        with (directory / "workspace" / TEST).open("a") as file:
            file.write("\n// External change after verification.\n")
    with fixture.ProtocolFixture(thinking="enabled") as server:
        server.outputs = [[fixture.call("request_input", "capture", message="Captured request.")]]
        if mode == "outside":
            server.outputs = [[fixture.call("edit_file", "outside",
                                             path="crates/jiguang-platform/src/tools.rs",
                                             version_id=1, edits=[{"old": "old", "new": "new"}])]]
        criterion = "unregistered" if mode == "missing" else "regression"
        args = [*cli, "resume", task, "--provider", "deepseek", "--model", "deepseek-flash",
                "--protocol", "messages", "--thinking", "enabled", "--endpoint", server.endpoint("messages"),
                "--api-key-env", "JG_REPLAY_API_KEY", "--profile", "deepseek-flash-messages-v19",
                "--max-tokens", "24000", "--max-steps", "1", "--max-tools", "24",
                "--max-input-bytes", "32000", "--max-output-tokens", "3000",
                "--repair-regression", criterion, "--input", REASON]
        result = subprocess.run(args, env=env, text=True, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=180)
        (directory / "run.log").write_text(result.stdout)
        events = list(map(json.loads, subprocess.check_output(
            [*cli, "status", task, "--events", "--after", "156"], env=env, text=True).splitlines()))
        summary = {
            "requests": len(server.requests),
            "tool_calls": [row["intent"]["call"] for row in events if row["kind"] == "tool_started"],
            "error": next((row["error"]["message"] for row in events if row["kind"] == "model_finished"
                           and row["error"]), None),
        }
        if mode in ("stale", "missing"):
            expected = "Reverify the current workspace" if mode == "stale" else "named trigger file"
            assert not server.requests and expected in result.stdout, result.stdout
            summary["blocked_before_request"] = expected
            return summary
        (wire, size), = server.requests
        assert list(summary["tool_calls"]) == [{"tool": "read_file", "path": TEST,
                                                "start_line": None, "end_line": None}], summary
        if mode == "outside":
            assert summary["error"], summary
        edit, = [tool for tool in wire["tools"] if tool["name"] == "edit_file"]
        assert edit["input_schema"]["properties"]["path"]["enum"] == [TEST], wire
        encoded = json.dumps(wire)
        assert REASON in encoded
        assert "authorizes changing the named test" in encoded
        assert "Replace a weak assertion or fixture" in encoded
        assert wire["thinking"]["type"] == "disabled", wire
        assert any(row["kind"] == "run_started" and row["run"]["repair_regression"]["criterion_id"] == "regression"
                   for row in events)
        summary["thinking"] = wire["thinking"]["type"]
        summary["encoded_bytes"] = size
        summary["edit_scope"] = edit["input_schema"]["properties"]["path"]["enum"]
        return summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=lambda arg: Path(arg).resolve(), required=True)
    parser.add_argument("--out", type=lambda arg: Path(arg).resolve(), required=True)
    options = parser.parse_args()
    options.out.mkdir(parents=True)
    results = {mode: trial(options.binary, options.out / mode, mode)
               for mode in ("capture", "outside", "stale", "missing")}
    print(json.dumps(results, indent=2))
