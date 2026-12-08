#!/usr/bin/env python3
"""Prepare two clean-tree tasks and score candidate patches through the same gates."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys
import traceback
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
ROOT = TASKS.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(TASKS / "JG-0061-diagnostic-source-selection" / "evidence"))
import migration
from holdouts import HOLDOUTS
from public_checks import PUBLIC, WorkspaceFixture, binary, cargo_args, check, command

PIN = "82e187940ef6aed6758265ebb57a1ae57bc6da10"
TREE = "458edf5e91293daa36dbc81686e9cb9c6d64c3b5"
REQUIRED = {
    "events": {"crates/jiguang-cli/tests/event_pages.rs",
               "crates/jiguang-cli/src/main.rs", "crates/jiguang-platform/src/storage/sqlite.rs"},
    "search": {"crates/jiguang-cli/tests/search_preview.rs",
               "crates/jiguang-core/src/tool_specs.rs", "crates/jiguang-platform/src/tools.rs"},
}
ALLOWED = {
    "events": REQUIRED["events"] | {"crates/jiguang-cli/src/commands.rs",
                                    "crates/jiguang-cli/src/inspection.rs"},
    "search": REQUIRED["search"],
}
CRITERIA = {
    "behavior": "Run the public behavior test before editing; pass it with the final patch.",
    "compile": "Compile all workspace targets, including tests.",
    "format": "Run the standalone Rustfmt check on the final patch.",
    "quality": "Verify strict workspace Clippy and the full locked test suite at the end.",
}


def write(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def prepare(task, case):
    case.mkdir(mode=0o700)
    repo = case / "workspace"
    repo.mkdir()
    git = migration.git
    git(repo, "init", "--quiet", "--template=")
    git(repo, "fetch", "--quiet", "--depth=1", str(ROOT), PIN)
    git(repo, "checkout", "--quiet", "--detach", "FETCH_HEAD")
    assert git(repo, "rev-parse", "HEAD^{tree}").strip() == TREE
    assert git(repo, "rev-list", "--count", "HEAD").strip() == "1"
    assert git(repo, "status", "--porcelain") == ""
    text = (HERE / f"{task}.md").read_text()
    write(case / "case.json", {"task": task, "commit": PIN, "tree": TREE,
                              "prompt_sha256": hashlib.sha256(text.encode()).hexdigest()})
    checks = [dict(id=name, requirement=requirement,
                   argv=[sys.executable, "-I", str(HERE / "public_checks.py"), name,
                         "--case", str(case)])
              for name, requirement in CRITERIA.items()]
    write(case / "criteria.json", checks)
    (case / "task.txt").write_text(
        f"Work only within the isolated Git workspace {repo}.\n"
        "Use the registered public checks below. The evaluator will independently inspect the diff.\n\n"
        + text + "\nRegistered checks:\n"
        + "".join(f"- {item['id']}: {shlex.join(item['argv'])}\n" for item in checks)
    )


def attempt(function):
    try:
        function()
        return True
    except (AssertionError, ValueError, subprocess.CalledProcessError, subprocess.TimeoutExpired):
        traceback.print_exc(limit=3)
        return False


def grade(case):
    repo = case / "workspace"
    manifest = json.loads((case / "case.json").read_text())
    task = manifest["task"]
    assert manifest["commit"] == PIN and manifest["tree"] == TREE
    prompt_hash = hashlib.sha256((HERE / f"{task}.md").read_bytes()).hexdigest()
    assert manifest["prompt_sha256"] == prompt_hash
    paths, patch = migration.paths_and_patch(repo)
    names = {row[3:] for row in paths}
    scope = (
        REQUIRED[task] <= names <= ALLOWED[task]
        and migration.git(repo, "rev-parse", "HEAD").strip() == PIN
        and all(row.startswith((" M ", "?? ", "M  ", "A  "))
                and (repo / row[3:]).is_file() and not (repo / row[3:]).is_symlink()
                for row in paths)
    )
    capture = re.findall(r"^([+-])[ \t]*(#!?\[(?:allow|expect)\([^\n]+)$", patch, re.M)
    additions = Counter(text for sign, text in capture if sign == "+") - Counter(
        text for sign, text in capture if sign == "-"
    )
    results = {}
    (case / "candidate.diff").write_text(patch)
    if scope and not additions:
        results = verify(case, task)
    unchanged = (paths, patch) == migration.paths_and_patch(repo)
    record = {
        "task": task, "prompt_sha256": prompt_hash, "scope": scope, "lint_intact": not bool(additions),
        "lint_exemptions_added": sorted(additions.elements()), "unchanged": unchanged,
        "checks": results, "patch_sha256": hashlib.sha256(patch.encode()).hexdigest(),
        "pass": bool(results and unchanged and all(results.values())),
    }
    write(case / "grade.json", record)
    print(json.dumps(record, indent=2))
    return 0 if record["pass"] else 1


def verify(case, task):
    try:
        built = binary(case)
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
        return {"build": False}
    with TemporaryDirectory(prefix="independent-", dir=case) as directory:
        base = Path(directory)
        (base / "public").mkdir()
        (base / "holdout").mkdir()
        public = WorkspaceFixture(built, base / "public")
        holdout = WorkspaceFixture(built, base / "holdout")
        results = {
            "behavior": attempt(lambda: PUBLIC[task](public)),
            "independent_behavior": attempt(lambda: HOLDOUTS[task](holdout)),
        }
    for name in ("compile", "format", "quality"):
        results[name] = attempt(lambda: check(name, case, task))
    results["regression"] = attempt(lambda: regression(case, task))
    return results


def regression(case, task):
    target = {"events": "event_pages", "search": "search_preview"}[task]
    output = command(["cargo", "test", "-p", "jiguang-cli", "--test", target,
                      *cargo_args(case)], case / "workspace")
    assert re.search(r"test result: ok\. [1-9]\d* passed;", output), output


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "judge"))
    parser.add_argument("--case", type=Path, required=True)
    parser.add_argument("--task", choices=tuple(REQUIRED))
    args = parser.parse_args()
    case = args.case.resolve()
    if args.action == "prepare":
        if args.task is None:
            parser.error("prepare requires --task")
        prepare(args.task, case)
    else:
        sys.exit(grade(case))
