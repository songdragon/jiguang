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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", required=True, type=Path)
    args = parser.parse_args()
    case = args.case.resolve()
    result = run_verifier(case)
    sys.stdout.buffer.write(result.stdout)
    sys.stderr.buffer.write(result.stderr)
    if result.returncode:
        subprocess_result = probe_original_call(case)
        if subprocess_result:
            body = json.dumps(subprocess_result, separators=(",", ":"))
            print(f"jiguang-check-invocation: {body}", file=sys.stderr)
    return result.returncode


if __name__ == "__main__":
    sys.exit(main())
