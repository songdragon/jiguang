#!/usr/bin/env python3
"""Check that the corrected regression rejects the previously surviving mutant."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys


TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0153-repair-reservation-and-regression-contract/evidence"))
from review_counterexample import bench, disable_later_runs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "patch", "target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=name != "target")
    args = parser.parse_args()
    bench.prepare("events", args.out)
    if args.target:
        (args.out / "target").symlink_to(args.target, target_is_directory=True)
    workspace = args.out / "workspace"
    subprocess.run(["git", "apply", args.patch], cwd=workspace, check=True)
    disable_later_runs(workspace)
    result = subprocess.run(["cargo", "test", "-p", "jiguang-cli", "--test", "event_pages", *bench.cargo_args(args.out)],
                            cwd=workspace, capture_output=True, text=True, timeout=240)
    combined = result.stdout + result.stderr
    (args.out / "mutation.log").write_text(combined)
    failures = re.findall(r"^test (.+) \.\.\. FAILED$", result.stdout, re.MULTILINE)
    assert result.returncode == 101 and failures and "panicked at" in result.stdout, combined
    print(json.dumps({"patch_sha256": sha256(args.patch.read_bytes()).hexdigest(),
                      "rejected_the_previous_mutation": True, "failing_tests": failures}, indent=2))


if __name__ == "__main__":
    main()
