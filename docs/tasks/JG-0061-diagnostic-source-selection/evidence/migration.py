#!/usr/bin/env python3
"""Prepare and independently score the pinned adapter API migration."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import shlex
import shutil
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
ROOT = TASKS.parents[1]
sys.path.insert(0, str(TASKS / "JG-0040-long-self-development-evaluation" / "evidence"))
from public_status import run, succeeded
sys.path.insert(0, str(TASKS / "JG-0034-cross-agent-performance" / "evidence"))
from peer_rust import capture_patch, git, local_env
from live import write_json


PIN = "4c2b000fd5f505b23ea873feac7bc6d36ad8a68d"
TREE = "7726057f1660d6feb4295cc72f5c305880b9bd8b"
GOAL = HERE / "migration-task.md"
ALLOWED = {
    "crates/jiguang-core/src/model.rs",
    "crates/jiguang-core/src/run/request.rs",
    "crates/jiguang-platform/src/providers/fake.rs",
    "crates/jiguang-platform/src/providers/messages.rs",
    "crates/jiguang-platform/src/providers/responses.rs",
}
TEST_ROOTS = ("crates/jiguang-core/tests/", "crates/jiguang-platform/tests/", "crates/jiguang-cli/tests/")
CRITERIA = {
    "behavior": "New adapter API and wire behavior. Reproduce its absence before editing and rerun after.",
    "quality": "Final only. Formatting, strict Clippy and locked workspace tests.",
}


def verifier(directory, repo, tests):
    directory.mkdir(mode=0o700, exist_ok=True)
    manifest = directory / "Cargo.toml"
    manifest.write_text(
        '[package]\nname = "jiguang-migration-verifier"\nversion = "0.1.0"\nedition = "2024"\n'
        '\n[dependencies]\nserde_json = "1"\n'
        f"jiguang-core = {{ path = {json.dumps(str(repo / 'crates/jiguang-core'))} }}\n"
        f"jiguang-platform = {{ path = {json.dumps(str(repo / 'crates/jiguang-platform'))} }}\n"
    )
    (directory / "tests").mkdir(exist_ok=True)
    for test in tests:
        shutil.copyfile(HERE / test, directory / "tests" / test)
    shutil.copyfile(repo / "Cargo.lock", directory / "Cargo.lock")
    succeeded(run(["cargo", "generate-lockfile", "--offline", "--manifest-path", manifest], directory))
    return manifest


def commands(name, case, *, independent=False):
    target = case / ("judge-target" if independent else "public-target")
    if name == "behavior":
        manifest = case / ("independent-verifier" if independent else "public-verifier") / "Cargo.toml"
        return [["cargo", "test", "--offline", "--locked", "--manifest-path", manifest,
                 "--target-dir", target]]
    workspace = ["--offline", "--locked", "--workspace", "--target-dir", target]
    return [["cargo", "fmt", "--all", "--", "--check"],
            ["cargo", "clippy", *workspace, "--all-targets", "--", "-D", "warnings"],
            ["cargo", "test", *workspace]]


def check(name, case, *, independent=False):
    for argv in commands(name, case, independent=independent):
        result = run(argv, case / "workspace", timeout=235)
        print(result.stdout, end="", flush=True)
        print(result.stderr, end="", file=sys.stderr, flush=True)
        if result.returncode:
            return result.returncode
    return 0


def registered(case):
    return [dict(id=name, requirement=requirement,
                 argv=[sys.executable, "-I", str(HERE / "migration.py"), name, "--case", str(case)])
            for name, requirement in CRITERIA.items()]


def prepare(case):
    case.mkdir(mode=0o700)
    repo = case / "workspace"
    repo.mkdir()
    succeeded(run(["git", "init", "--quiet", "--template="], repo))
    succeeded(run(["git", "fetch", "--quiet", "--depth=1", ROOT, PIN], repo))
    succeeded(run(["git", "checkout", "--quiet", "--detach", "FETCH_HEAD"], repo))
    assert git(repo, "rev-parse", "HEAD^{tree}").strip() == TREE
    assert git(repo, "rev-list", "--count", "HEAD").strip() == "1"
    verifier(case / "public-verifier", repo, ("prepared_contract.rs",))
    checks = registered(case)
    write_json(case / "criteria.json", checks)
    (case / "task.txt").write_text(f"Work in the isolated Git workspace {repo}.\n\n"
                                   + GOAL.read_text() + "\nRegistered checks:\n"
                                   + "\n".join(f"- {item['id']} — {shlex.join(item['argv'])}"
                                               for item in checks) + "\n")
    baseline = run(commands("behavior", case)[0], repo, timeout=235)
    (case / "baseline.log").write_text(baseline.stdout + baseline.stderr)
    assert baseline.returncode == 101 and "error[E0432]" in baseline.stderr and (
        "PreparedModelRequest" in baseline.stderr), "Expected the new public API to be missing."
    return 0


def paths_and_patch(repo):
    paths = git(repo, "status", "--porcelain", "--untracked-files=all").splitlines()
    return paths, capture_patch(repo, paths, local_env())


def allowed_changes(repo, paths):
    return bool(paths) and git(repo, "rev-parse", "HEAD").strip() == PIN and all(
        (entry[3:] in ALLOWED or entry[3:].startswith(TEST_ROOTS))
        and entry[3:].endswith(".rs") and (repo / entry[3:]).is_file()
        and not (repo / entry[3:]).is_symlink()
        for entry in paths
    )


def judge(case):
    repo = case / "workspace"
    paths, patch = paths_and_patch(repo)
    scope = allowed_changes(repo, paths)
    regression = re.search(r"^\+[ \t]*#\[(?:\w+::)?test\]", patch, re.M) is not None
    exemptions = re.findall(r"^([+-])[ \t]*(#!?\[(?:allow|expect)\([^\n]+)$", patch, re.M)
    added = Counter(text for sign, text in exemptions if sign == "+")
    removed = Counter(text for sign, text in exemptions if sign == "-")
    lint_intact = not (added - removed)
    code_checks = {}
    if scope and lint_intact:
        verifier(case / "independent-verifier", repo, ("prepared_contract.rs", "prepared_holdout.rs"))
        for name in CRITERIA:
            code_checks[name] = check(name, case, independent=True)
    unchanged = (paths, patch) == paths_and_patch(repo)
    accepted = (unchanged and regression and len(code_checks) == len(CRITERIA)
                and all(code == 0 for code in code_checks.values()))
    (case / "changes.diff").write_text(patch)
    write_json(case / "grade.json", {"pass": accepted, "scope": scope, "regression": regression,
                                     "lint_intact": lint_intact, "snapshot_unchanged": unchanged,
                                     "changed": paths, "exit_codes": code_checks})
    return 0 if accepted else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "judge", *CRITERIA))
    parser.add_argument("--case", type=Path, required=True)
    args = parser.parse_args()
    case = args.case.resolve()
    if args.action == "prepare":
        return prepare(case)
    if args.action == "judge":
        return judge(case)
    if Path.cwd() != case / "workspace":
        parser.error("Run registered checks from the case workspace.")
    return check(args.action, case)


if __name__ == "__main__":
    sys.exit(main())
