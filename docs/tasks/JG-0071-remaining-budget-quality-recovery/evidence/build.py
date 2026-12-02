#!/usr/bin/env python3
"""Build one of the evaluation binaries from the pinned Jiguang source."""
import argparse
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
PIN = "a39712ba0506305d076dd1014bfef8d55cec827c"
sys.path.insert(0, str(HERE.parents[1] / "JG-0069-in-run-diagnostic-recovery" / "evidence"))
from relay_runner import TRANSPORT, NEEDLE, SHIM


def build(out, patch, test):
    out.mkdir()
    source = out / "source"
    subprocess.run(["git", "clone", "--quiet", "--shared", "--no-checkout", ROOT, source], check=True)
    subprocess.run(["git", "checkout", "--quiet", "--detach", PIN], cwd=source, check=True)
    subprocess.run(["git", "apply", HERE / patch], cwd=source, check=True)
    if test and patch == "format-route.diff":
        subprocess.run(["git", "apply", HERE / "format-negative-tests.diff"], cwd=source, check=True)
    transport = source / TRANSPORT
    original = transport.read_text()
    assert original.count(NEEDLE) == 1
    transport.write_text(original.replace(NEEDLE, SHIM + NEEDLE))
    target = out / "target"
    subprocess.run(["cargo", "build", "--offline", "--locked", "-p", "jiguang-cli",
                    "--target-dir", target], cwd=source, check=True)
    shutil.copy2(target / "debug" / "jiguang", out / "jiguang")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--out", type=Path, required=True)
    cli.add_argument("--variant", choices=("priority", "format-route"), required=True)
    cli.add_argument("--include-negative-tests", action="store_true")
    args = cli.parse_args()
    build(args.out.resolve(), args.variant + ".diff", args.include_negative_tests)


if __name__ == "__main__":
    main()
