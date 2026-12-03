#!/usr/bin/env python3
"""Test the verified GPT search patch against the two review findings."""

import argparse
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
BENCH = TASKS / "JG-0073-blind-self-development/evidence"
ORIGINAL = (TASKS / "JG-0177-scoped-regression-and-search-matrix/evidence"
            / "cold-search/openai-search/candidate.diff")
SOURCE = "crates/jiguang-platform/src/tools.rs"
REGRESSION = "crates/jiguang-cli/tests/search_preview.rs"
MUTATIONS = {
    "leading-space": ("search_preview(line, match_start)\n",
                      'if line.len() <= 512 { format!(" {line}") } else { search_preview(line, match_start) }\n'),
    "last-match": ("let Some(match_start) = line.find(query)",
                   "let Some(match_start) = line.rfind(query)"),
}


def check_case(root, name, replacement, test):
    case = root / name
    subprocess.run([sys.executable, "-I", BENCH / "grade.py", "prepare",
                    "--case", case, "--task", "search"], check=True, timeout=120)
    repo = case / "workspace"
    subprocess.run(["git", "apply", ORIGINAL], cwd=repo, check=True)
    old, new = replacement
    source = repo / SOURCE
    text = source.read_text()
    assert text.count(old) == 1
    source.write_text(text.replace(old, new))
    if test:
        (repo / REGRESSION).write_bytes(test.read_bytes())
    args = ["cargo", "test", "-p", "jiguang-cli", "--test", "search_preview",
            "--offline", "--locked", "--target-dir", case / "target"]
    run = subprocess.run(args, cwd=repo, capture_output=True, text=True, timeout=150)
    output = run.stdout + run.stderr
    (case / "mutation.log").write_text(output)
    assert "running " in output and "test result:" in output, name
    return {"code": run.returncode, "regression_rejects_mutation": "test result: FAILED" in output}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=lambda path: Path(path).resolve())
    parser.add_argument("--test", type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    args.out.mkdir()
    results = {name: check_case(args.out, name, replacement, args.test)
               for name, replacement in MUTATIONS.items()}
    (args.out / "mutation.json").write_text(json.dumps(results, indent=2) + "\n")
    print(json.dumps(results, indent=2))
    if args.test is None:
        assert all(result["code"] == 0 for result in results.values()), results
    else:
        assert all(result["regression_rejects_mutation"] for result in results.values()), results


if __name__ == "__main__":
    main()
