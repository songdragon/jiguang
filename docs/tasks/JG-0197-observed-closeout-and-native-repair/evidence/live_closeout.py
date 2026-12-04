#!/usr/bin/env python3
"""Submit one official no-tool verdict from the observed closeout rehearsal."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "rehearsal", "out"):
        parser.add_argument("--" + name, type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--source-commit", required=True)
    args = parser.parse_args()
    if not os.environ.get("OPENAI_API_KEY"):
        parser.error("OPENAI_API_KEY is required")
    replay = json.loads((args.rehearsal / "replay.json").read_text())
    assert replay["includes_unchanged_format_proof"] and replay["tool_count"] == 0
    assert replay["closeout"]["remaining"] == 1453 and replay["closeout"]["reservation"]
    case = args.rehearsal / "case"
    args.out.mkdir(mode=0o700)
    command = [args.binary]
    prefix = ["--workspace", str(case / "workspace"), "--data-dir", str(case / "state")]
    env = {key: value for key, value in os.environ.items()
           if key not in {"DEEPSEEK_API_KEY", "GLM_API_KEY", "ANTHROPIC_API_KEY"}}

    def status():
        return list(map(json.loads, subprocess.check_output(
            [*command, "status", *prefix, "--events"], text=True, env=env).splitlines()))

    initial = status()
    with (args.out / "run.log").open("w") as log:
        result = subprocess.run([*command, "resume", *prefix, "--review-before-completion",
                                 "--max-runs", "1", "--max-steps", "1", "--max-tokens", "1453",
                                 "--max-tools", "1", "--max-input-bytes", "32000",
                                 "--max-output-tokens", "6000", "--request-timeout", "80",
                                 "--timeout", "150"],
                                cwd=case / "workspace", env=env,
                                stdout=log, stderr=subprocess.STDOUT, check=False)
    current = status()
    assert current[:len(initial)] == initial
    new = current[len(initial):]
    (args.out / "events.jsonl").write_text("".join(json.dumps(row) + "\n" for row in new))
    format_proof, = (row["unchanged_workspace_after_review_format"] for row in initial
                     if row.get("unchanged_workspace_after_review_format"))
    summary = {
        "source_commit": args.source_commit,
        "binary_sha256": sha256(args.binary.read_bytes()).hexdigest(),
        "unchanged_format_snapshot": format_proof, "exit_code": result.returncode,
        "reservation": next((row.get("token_reservation") for row in new
                             if row["kind"] == "model_started"), None),
        "usage": next((row.get("usage") for row in new if row["kind"] == "model_finished"), None),
        "report": next((row["report"] for row in new if row["kind"] == "run_settled"), None),
    }
    (args.out / "result.json").write_text(json.dumps(summary, indent=2) + "\n")


if __name__ == "__main__":
    main()
