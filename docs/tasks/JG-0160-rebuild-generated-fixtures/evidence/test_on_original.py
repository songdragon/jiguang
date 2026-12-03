#!/usr/bin/env python3
"""Run only the candidate regression against the original search implementation."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
source = TASKS / "JG-0073-blind-self-development/evidence/grade.py"
spec = spec_from_file_location("bench", source)
bench = module_from_spec(spec)
spec.loader.exec_module(bench)
TEST = Path("crates/jiguang-cli/tests/search_preview.rs")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("candidate", "out"):
        parser.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    parser.add_argument("--target", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    bench.prepare("search", args.out)
    if args.target:
        (args.out / "target").symlink_to(args.target, target_is_directory=True)
    shutil.copy2(args.candidate / TEST, args.out / "workspace" / TEST)
    result = subprocess.run(
        ["cargo", "test", "-p", "jiguang-cli", "--test", "search_preview", *bench.cargo_args(args.out)],
        cwd=args.out / "workspace", text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        timeout=240,
    )
    (args.out / "run.log").write_text(result.stdout)
    lines = [line for line in result.stdout.splitlines()
             if "search_preview" in line or line.startswith("test result:") or "panicked" in line]
    print(json.dumps({"test_executes": "running " in result.stdout, "exit_code": result.returncode,
                      "detected_original_bug": result.returncode != 0 and "panicked" in result.stdout,
                      "summary": lines}, indent=2))


if __name__ == "__main__":
    main()
