#!/usr/bin/env python3
"""Independently check whether one observed Rustfmt diff is the remaining defect."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
import grade


def files(repo):
    paths = grade.git(repo, "status", "--porcelain", "--untracked-files=all").splitlines()
    return {row[3:]: hashlib.sha256((repo / row[3:]).read_bytes()).hexdigest() for row in paths}


def assess(case, patch):
    grade.prepare(case, preflight=False)
    workspace = case / "workspace"
    grade.succeeded(grade.run(["git", "apply", patch], workspace))
    before = files(workspace)
    check = grade.run(["cargo", "fmt", "--all", "--", "--check"], workspace)
    diagnostic = check.stdout + check.stderr
    headers = re.findall(r"(?m)^Diff in (.*):(\d+):$", diagnostic)
    assert check.returncode != 0 and len(headers) == 1, diagnostic
    path, line = headers[0]
    name = str(Path(path).relative_to(workspace))
    assert name in before and name in grade.ALLOWED
    grade.succeeded(grade.run(["cargo", "fmt", "--all"], workspace))
    after = files(workspace)
    assert before.keys() == after.keys()
    assert [file for file in before if before[file] != after[file]] == [name]
    result = grade.run([sys.executable, "-I", grade.HERE / "grade.py", "judge", "--case", case],
                       workspace, timeout=570)
    (case / "judge.log").write_text(result.stdout + result.stderr)
    receipt = {
        "source_patch_sha256": hashlib.sha256(patch.read_bytes()).hexdigest(),
        "diagnostic_path": name,
        "diagnostic_line": int(line),
        "single_file_change": True,
        "before": before[name],
        "after": after[name],
        "independent": json.loads((case / "grade.json").read_text()),
        "passed_after_format_only": result.returncode == 0,
        "diagnostics": re.findall(r"(?m)^error\[(E\d+)\]", result.stdout + result.stderr),
    }
    grade.write(case / "receipt.json", receipt)
    print(json.dumps(receipt, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", required=True, type=Path)
    parser.add_argument("--patch", required=True, type=Path)
    a = parser.parse_args()
    assess(a.case.resolve(), a.patch.resolve())


if __name__ == "__main__":
    main()
