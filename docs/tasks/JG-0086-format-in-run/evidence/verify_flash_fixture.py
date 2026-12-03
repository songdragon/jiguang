#!/usr/bin/env python3
"""Run the frozen regression and record the actual CLI stream and ledger behavior."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory


def probe(binary: Path, root: Path) -> dict | None:
    workspace = root / "repo"
    workspace.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=workspace, check=True)
    (workspace / "file.txt").write_text("Offline read-only fixture.\n")
    script = root / "fake.json"
    script.write_text('[{"action":"tool","call":{"tool":"read_file","path":"file.txt"}}]')
    argv = ["run", "Inspect the workspace", "--verify", '["true"]', "--max-steps", "1",
            "--max-runs", "2", "--fake-script"]
    prefix = [binary, "--workspace", workspace, "--data-dir", root / "state"]
    executed = subprocess.run([*prefix, *argv, script], cwd=workspace, capture_output=True,
                              text=True, timeout=30)
    recorded = subprocess.check_output([*prefix, "status", "--events"], cwd=workspace,
                                       text=True, timeout=15)
    events = list(map(json.loads, recorded.splitlines()))
    runs = list(dict.fromkeys(row["run_id"] for row in events if isinstance(row.get("run_id"), str)))
    stdout_headers = [line for line in executed.stdout.splitlines() if line.startswith("Run: ")]
    stderr_headers = [line for line in executed.stderr.splitlines() if line.startswith("Run: ")]
    if executed.returncode != 1 or stdout_headers or len(stderr_headers) != 2 or len(runs) != 2:
        return None
    return {"argv": ["jiguang", *argv, "<offline Fake fixture>"], "exit_code": executed.returncode,
            "stderr": "\n".join(stderr_headers),
            "working_example": {"stdout_run_headers": len(stdout_headers),
                                "stderr_run_headers": len(stderr_headers),
                                "ledger_run_ids_in_sequence": runs,
                                "ledger_event_sequence_key": "seq"}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", required=True, type=Path)
    args = parser.parse_args()
    case = args.case.resolve()
    workspace = case / "workspace"
    result = subprocess.run(["cargo", "test", "-p", "jiguang-cli", "--test", "event_pages",
                             "--locked", "--offline", "--target-dir", case / "target"],
                            cwd=workspace, capture_output=True, timeout=180,
                            env={**os.environ, "RUST_BACKTRACE": "1"})
    sys.stdout.buffer.write(result.stdout)
    sys.stderr.buffer.write(result.stderr)
    if result.returncode:
        source_path = workspace / "crates/jiguang-cli/tests/event_pages.rs"
        source = source_path.read_text() if source_path.is_file() else ""
        match = re.search(r"let report = String::from_utf8_lossy\(&run\.stdout\)", source)
        if match:
            try:
                with TemporaryDirectory(prefix="flash-streams-", dir=case) as directory:
                    evidence = probe(case / "target/debug/jiguang", Path(directory))
            except (OSError, ValueError, subprocess.SubprocessError):
                evidence = None
            if evidence:
                evidence["source_line"] = source.count("\n", 0, match.start()) + 1
                body = json.dumps(evidence, separators=(",", ":"))
                if len(body.encode()) <= 640:
                    print(f"jiguang-check-invocation: {body}", file=sys.stderr)
    return result.returncode


if __name__ == "__main__":
    sys.exit(main())
