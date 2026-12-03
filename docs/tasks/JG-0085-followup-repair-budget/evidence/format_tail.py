#!/usr/bin/env python3
"""Evaluate deterministic formatting after the official model's frozen patch."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
sys.path.insert(0, str(TASKS / "JG-0075-early-registered-regression" / "evidence"))
from replay import BENCH, prepare, regression, turn


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    options = parser.parse_args()
    binary, case = options.binary.resolve(), options.out.resolve()
    prepare("events", case)
    workspace = case / "workspace"
    patch = HERE / "openai-resume.diff"
    subprocess.run(["git", "apply", patch], cwd=workspace, check=True)
    checks = json.loads((case / "criteria.json").read_text())
    checks.append(regression("events", case))
    formatted_path = "crates/jiguang-cli/tests/event_pages.rs"
    before = (workspace / formatted_path).read_bytes()
    command = ["cargo", "fmt", "--all"]
    actions = [turn("run_command", argv=command)]
    actions.extend(turn("verify", criterion_id=check["id"]) for check in checks)
    actions.append({"action": "finish", "message": "Authorized formatting and all registered checks passed."})
    script = case / "format.json"
    script.write_text(json.dumps(actions))
    prefix = [binary, "--workspace", workspace, "--data-dir", case / "state"]
    args = [*prefix, "run", "Format the existing candidate and run the registered checks.",
            "--allow-command", json.dumps(command), "--fake-script", script]
    for check in checks:
        args.extend(["--accept", json.dumps(check)])
    with (case / "run.log").open("x") as log:
        tool_run = subprocess.run(args, cwd=workspace, stdout=log, stderr=subprocess.STDOUT, timeout=240)
    assert tool_run.returncode == 0, (case / "run.log").read_text()
    status = json.loads(subprocess.check_output([*prefix, "status", "--json"], timeout=20))
    report = status["report"]
    assert report["outcome"] == "completed" and report["known_tokens"] == 0
    assert not report["missing_checks"] and len(report["verified_checks"]) == len(checks)
    with (case / "judge.log").open("x") as log:
        result = subprocess.run([sys.executable, str(BENCH / "grade.py"), "judge", "--case", case],
                                stdout=log, stderr=subprocess.STDOUT, timeout=840)
    assert result.returncode == 0, (case / "judge.log").read_text()
    grade = json.loads((case / "grade.json").read_text())
    data = {"command": command, "setup": "Scripted follow-up from a frozen official-model patch",
            "starting_patch_sha256": hashlib.sha256(patch.read_bytes()).hexdigest(),
            "before_fixture_sha256": hashlib.sha256(before).hexdigest(),
            "after_fixture_sha256": hashlib.sha256((workspace / formatted_path).read_bytes()).hexdigest(),
            "outcome": report["outcome"], "known_tokens": report["known_tokens"],
            "verification_ids": [check["criterion_id"] for check in report["verified_checks"]],
            "independent_grade": grade}
    print(json.dumps(data, indent=2))


if __name__ == "__main__":
    main()
