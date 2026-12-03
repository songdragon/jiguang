#!/usr/bin/env python3
"""Verify that an actual generated regression detects the original search behavior."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory


def test(workspace, target):
    result = subprocess.run(
        ["cargo", "test", "-p", "jiguang-cli", "--test", "search_preview", "--locked", "--offline",
         "--target-dir", target], cwd=workspace, text=True, capture_output=True, timeout=240,
    )
    return {"exit_code": result.returncode, "test_executed": "running 1 test" in result.stdout,
            "assertion_failed": "panicked at" in result.stdout and "test result: FAILED" in result.stdout,
            "failure": result.stdout.split("\nfailures:\n", 1)[-1][:1200] if result.returncode else None}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("case", "target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--fixture-probe", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    source = "crates/jiguang-platform/src/tools.rs"
    patch_sha = sha256((args.case / "candidate.diff").read_bytes()).hexdigest()
    args.target.mkdir(parents=True, exist_ok=True)
    # A relocated workspace can have the same package-relative fingerprints as the verifier.
    with TemporaryDirectory(prefix="jg144-mutation-", dir=args.target) as temporary:
        workspace = Path(temporary) / "workspace"
        target = Path(temporary) / "target"
        shutil.copytree(args.case / "workspace", workspace, symlinks=True)
        if args.fixture_probe:
            subprocess.run(["git", "apply", args.fixture_probe], cwd=workspace, check=True)
        positive = test(workspace, target)
        negative = None
        if positive["exit_code"] == 0 and positive["test_executed"]:
            previous = subprocess.check_output(["git", "show", f"HEAD:{source}"], cwd=workspace)
            (workspace / source).write_bytes(previous)
            negative = test(workspace, target)
    rejected = bool(negative and negative["exit_code"] and negative["test_executed"] and negative["assertion_failed"])
    print(json.dumps({"candidate_patch_sha256": patch_sha, "restored_implementation_from_pinned_head": source,
                      "fixture_probe_sha256": sha256(args.fixture_probe.read_bytes()).hexdigest() if args.fixture_probe else None,
                      "positive": positive, "negative": negative, "mutation_rejected": rejected}, indent=2))


if __name__ == "__main__":
    main()
