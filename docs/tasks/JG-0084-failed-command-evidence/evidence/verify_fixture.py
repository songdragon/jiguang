#!/usr/bin/env python3
"""Reproduce a known failing CLI invocation while preserving the regression exit status."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys


def run_verifier(case: Path) -> subprocess.CompletedProcess:
    args = ["cargo", "test", "-p", "jiguang-cli", "--test", "event_pages", "--locked",
            "--offline", "--target-dir", case / "target"]
    return subprocess.run(args, cwd=case / "workspace", capture_output=True, timeout=180,
                          env={**os.environ, "RUST_BACKTRACE": "1"})


def probe_original_call(case: Path) -> dict | None:
    path = case / "workspace/crates/jiguang-cli/tests/event_pages.rs"
    source = path.read_text()
    if not re.search(r'\.args\(\[\s*"run",\s*"Inspect the workspace",\s*"--verify",\s*"false",', source):
        return None
    binary = case / "target/debug/jiguang"
    fake = case / "probe-fake.json"
    fake.write_text('[{"action":"needs_input","message":"Offline CLI argument probe."}]')
    argv = ["run", "Inspect the workspace", "--verify", "false", "--fake-script", str(fake)]
    command = [binary, "--workspace", case / "workspace", "--data-dir", case / "probe-state", *argv]
    probe = subprocess.run(command, cwd=case / "workspace", capture_output=True, text=True, timeout=15)
    stderr = probe.stderr.strip()
    if probe.returncode != 2 or "Expected a JSON argv array" not in stderr:
        return None
    return {"argv": ["jiguang", *argv[:-1], "<offline Fake fixture>"],
            "exit_code": probe.returncode, "stderr": stderr[:360]}


def probe_fake_contract(case: Path) -> dict | None:
    source = (case / "workspace/crates/jiguang-cli/tests/event_pages.rs").read_text()
    match = re.search(r'"call": \{"id": id, "name": "read_file", "arguments": \{"path": "README\.md"\}\}', source)
    if not match:
        return None
    workspace = case / "probe-repo"
    if not workspace.exists():
        workspace.mkdir()
        subprocess.run(["git", "init", "-q"], cwd=workspace, check=True)
        (workspace / "README.md").write_text("Offline read-only Fake fixture.\n")
    binary = case / "target/debug/jiguang"
    invalid = {"action": "tool", "call": {"id": "read-first", "name": "read_file",
                                        "arguments": {"path": "README.md"}}}
    valid = {"action": "tool", "call": {"tool": "read_file", "path": "README.md"}}
    fake = case / "probe-fake.json"
    argv = ["run", "Inspect the workspace", "--verify", '["false"]', "--fake-script"]
    for suffix, entry in (("invalid", invalid), ("valid", valid)):
        fake.write_text(json.dumps([entry, {"action": "needs_input", "message": "Probe done."}]))
        command = [binary, "--workspace", workspace, "--data-dir", case / suffix, *argv, fake]
        probe = subprocess.run(command, cwd=workspace, capture_output=True, text=True, timeout=15)
        if suffix == "invalid":
            stderr = next((line for line in probe.stderr.splitlines() if "Fake script:" in line), "")
            if probe.returncode != 2 or not stderr:
                return None
        elif probe.returncode != 1 or "Run outcome: NeedsInput" not in probe.stdout or "Tool: read_file" not in probe.stderr:
            return None
    return {"argv": ["jiguang", *argv, "<offline Fake fixture>"], "exit_code": 2,
            "stderr": stderr[:260], "source_line": source.count("\n", 0, match.start()) + 1,
            "working_example": valid}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", required=True, type=Path)
    parser.add_argument("--fake-contract", action="store_true")
    args = parser.parse_args()
    case = args.case.resolve()
    result = run_verifier(case)
    sys.stdout.buffer.write(result.stdout)
    sys.stderr.buffer.write(result.stderr)
    if result.returncode:
        subprocess_result = (probe_fake_contract if args.fake_contract else probe_original_call)(case)
        if subprocess_result:
            body = json.dumps(subprocess_result, separators=(",", ":"))
            print(f"jiguang-check-invocation: {body}", file=sys.stderr)
    return result.returncode


if __name__ == "__main__":
    sys.exit(main())
