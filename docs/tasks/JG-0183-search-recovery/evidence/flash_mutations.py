#!/usr/bin/env python3
"""Run the Flash candidate's search regression against two isolated defects."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2]
                       / "JG-0073-blind-self-development/evidence"))
from grade import prepare


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("patch", "out", "target"):
        parser.add_argument(f"--{option}", required=True,
                            type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    args.out.mkdir()
    edits = {
        "leading_space": ("return line.to_owned();", 'return format!(" {line}");'),
        "last_match": ("line.find(query)", "line.rfind(query)"),
    }
    results = {"patch_sha256": sha256(args.patch.read_bytes()).hexdigest(), "cases": {}}
    for name in ("original", *edits):
        case = args.out / name
        prepare("search", case)
        repo = case / "workspace"
        subprocess.run(["git", "apply", args.patch], cwd=repo, check=True)
        if name in edits:
            path = repo / "crates/jiguang-platform/src/tools.rs"
            before, rest = path.read_text().split("\nfn search_preview(", 1)
            function, after = rest.split("\nfn floor_char_boundary(", 1)
            old, new = edits[name]
            assert function.count(old) == 1, name
            path.write_text(before + "\nfn search_preview(" + function.replace(old, new)
                            + "\nfn floor_char_boundary(" + after)
        command = ["cargo", "test", "-p", "jiguang-cli", "--test", "search_preview",
                   "--offline", "--locked", "--target-dir", args.target]
        run = subprocess.run(command, cwd=repo, capture_output=True, text=True, timeout=180)
        log = run.stdout + run.stderr
        (case / "test.log").write_text(log)
        results["cases"][name] = {
            "exit_code": run.returncode,
            "ran_test_binary": "running " in log and "test result:" in log,
            "assertions": [line.strip() for line in log.splitlines()
                           if line.startswith(("assertion ", "thread '"))],
        }
    print(json.dumps(results, indent=2))
    cases = results["cases"]
    assert all(case["ran_test_binary"] for case in cases.values()), results
    assert cases["original"]["exit_code"] == 0, results
    assert all(cases[name]["exit_code"] == 101 and cases[name]["assertions"]
               for name in edits), results


if __name__ == "__main__":
    main()
