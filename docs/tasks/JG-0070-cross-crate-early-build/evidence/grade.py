#!/usr/bin/env python3
"""Prepare the pinned self-development task and independently score a patch."""
import argparse
from collections import Counter
from pathlib import Path
import json
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
OLDER = HERE.parents[1] / "JG-0061-diagnostic-source-selection" / "evidence"
sys.path.insert(0, str(OLDER))
import migration

sys.path.insert(0, str(ROOT / "evals"))
from recover import FAULT

PIN = "82758ce9034e15e47fbf5f022fc7843cebd91d0e"
TREE = "aaef8b827d59523ee1ebf40a5ddd589f32ee0591"
GOAL = HERE / "task.md"
COMPILE = ["cargo", "check", "--workspace", "--all-targets", "--locked"]
TEST = "crates/jiguang-cli/tests/check_status.rs"
CORE = "crates/jiguang-core/src/completion.rs"
ALLOWED = {CORE, TEST} | {
    f"crates/jiguang-cli/src/{name}.rs" for name in ("main", "commands", "inspection", "render")
}
run = migration.run
git = migration.git
write = migration.write_json
succeeded = migration.succeeded


def registered(case):
    return [
        {"id": "behavior", "requirement": "Reproduce before editing; rerun after editing.",
         "argv": [sys.executable, "-I", str(Path(__file__).resolve()), "behavior", "--case", str(case)]},
        {"id": "compile", "requirement": "Compile the whole workspace including all test targets.",
         "argv": COMPILE},
        {"id": "quality", "requirement": "Final only. Format, strict Clippy, and workspace tests.",
         "argv": [sys.executable, "-I", str(Path(__file__).resolve()), "quality", "--case", str(case)]},
    ]


def checkout(repo):
    repo.mkdir()
    succeeded(run(["git", "init", "--quiet", "--template="], repo))
    succeeded(run(["git", "fetch", "--quiet", "--depth=1", ROOT, PIN], repo))
    succeeded(run(["git", "checkout", "--quiet", "--detach", "FETCH_HEAD"], repo))
    assert git(repo, "rev-parse", "HEAD^{tree}").strip() == TREE
    assert git(repo, "rev-list", "--count", "HEAD").strip() == "1"


def prepare(case, preflight=True):
    case.mkdir(mode=0o700)
    repo = case / "workspace"
    checkout(repo)
    checks = registered(case)
    write(case / "criteria.json", checks)
    (case / "task.txt").write_text(
        f"Work only within the isolated Git workspace {repo}.\n\n"
        + GOAL.read_text()
        + "\nRegistered acceptance commands:\n"
        + "".join(f"- {item['id']}: {shlex.join(item['argv'])}\n" for item in checks)
    )
    if preflight:
        result = run(checks[0]["argv"], repo, timeout=130)
        (case / "baseline.log").write_text(result.stdout + result.stderr)
        assert result.returncode == 101 and "unresolved imports" in result.stderr
        assert "CheckAssessment" in result.stderr and "assess_check" in result.stderr
    assert not git(repo, "status", "--porcelain").strip()


def external_core(case, holdout):
    repo = case / "workspace"
    directory = case / ("independent-core" if holdout else "public-core")
    tests = directory / "tests"
    if not tests.exists():
        tests.mkdir(parents=True)
        (directory / "Cargo.toml").write_text(
            '[package]\nname="jiguang-check-assessment-verifier"\nversion="0.1.0"\n'
            'edition="2024"\n[dependencies]\nserde_json="1"\n'
            f'jiguang-core={{path={json.dumps(str(repo / "crates/jiguang-core"))}}}\n'
        )
        copies = ["public_core.rs", "holdout_core.rs"] if holdout else ["public_core.rs"]
        for file in copies:
            shutil.copy2(HERE / file, tests / file)
        shutil.copy2(repo / "Cargo.lock", directory / "Cargo.lock")
        succeeded(run(["cargo", "generate-lockfile", "--offline", "--manifest-path",
                       directory / "Cargo.toml"], directory))
    return run(["cargo", "test", "--offline", "--locked", "--manifest-path", directory / "Cargo.toml",
                "--target-dir", repo / "target"], repo, timeout=150)


def cli_checks(binary, holdout):
    with tempfile.TemporaryDirectory(prefix="jiguang-check-query-") as temp:
        case = Path(temp)
        repo = case / "repo"
        repo.mkdir()
        succeeded(run(["git", "init", "--quiet", "--template="], repo))
        (repo / "input.txt").write_text("v1\n")
        state = case / "data"
        script = case / "script.json"

        def cli(*argv):
            return run([binary, "--workspace", repo, "--data-dir", state, *argv], repo)

        def fake(goal, checks, actions):
            write(script, actions)
            result = cli("run", goal, "--verify", json.dumps(checks), "--fake-script", script)
            return result

        verified_tools = [
            {"action": "tool", "call": {"tool": "verify", "criterion_id": "check-1"}},
            {"action": "finish", "message": "Verified."},
        ]
        succeeded(fake("A task with a successful check", ["true"], verified_tools))
        status = json.loads(succeeded(cli("status", "--json")))
        task = status["task"]["id"]
        selected = cli("status", task, "--json", "--check", "check-1")
        assert selected.stdout.endswith("\n") and selected.stdout.count("\n") == 1
        successful = json.loads(succeeded(selected))
        assert successful["state"] == "verified" and successful["check"]["criterion_id"] == "check-1"
        assert successful["check"]["evidence"]["exit_code"] == 0
        assert successful["check"]["argv"] == ["true"]
        assert successful["check"]["evidence"]["before"] == successful["check"]["evidence"]["after"]

        (repo / "input.txt").write_text("v2\n")
        stale = json.loads(succeeded(cli("status", "--json", "--check", "check-1")))
        assert stale == {"state": "missing", "check": {
            "criterion_id": "check-1", "reason": "workspace_changed"}}, stale
        unspecified = cli("status", task, "--json", "--check", "CHECK-1")
        assert unspecified.returncode == 2 and not unspecified.stdout
        if not holdout:
            return

        assert cli("status", "--check", "check-1").returncode == 2
        assert cli("status", "--json", "--events", "--check", "check-1").returncode == 2
        failure = fake("A different task with a failed check", ["false"], [
            verified_tools[0], {"action": "needs_input", "message": "Check failed."},
        ])
        assert failure.returncode == 1, failure.stderr
        current = json.loads(succeeded(cli("status", "--json", "--check", "check-1")))
        assert current["check"]["reason"] == "failed", current
        assert json.loads(succeeded(cli("status", task, "--json", "--check", "check-1"))) == stale
        succeeded(cli("revise", task, "--goal", "New revision for the old task"))
        revised = json.loads(succeeded(cli("status", task, "--json", "--check", "check-1")))
        assert revised["check"]["reason"] == "task_revised", revised

        with sqlite3.connect(next(state.glob("*/tasks.sqlite3"))) as db:
            db.executescript(FAULT)
        faulted = fake("A third task interrupted after an unrelated write", ["true"], [
            verified_tools[0], {"action": "tool", "call": {"tool": "write_file",
            "path":"out.txt", "contents":"written\n", "expected_sha256":None}},
        ])
        assert faulted.returncode == 2 and "injected result commit failure" in faulted.stderr
        pending = json.loads(succeeded(cli("status", "--json", "--check", "check-1")))
        assert pending["check"]["reason"] == "evidence_unavailable", pending
        assert (repo / "out.txt").read_text() == "written\n"


def behavior(case, holdout=False):
    result = external_core(case, holdout)
    project = case / "workspace"
    emit(result)
    if result.returncode:
        return result.returncode
    result = run(["cargo", "build", "--offline", "--locked", "-p", "jiguang-cli"],
                 project, timeout=150)
    emit(result)
    if result.returncode:
        return result.returncode
    cli_checks(project / "target/debug/jiguang", holdout)
    return 0


def emit(result):
    print(result.stdout, end="", flush=True)
    print(result.stderr, end="", file=sys.stderr, flush=True)


def quality(repo):
    commands = [
        ["cargo", "fmt", "--all", "--", "--check"],
        ["cargo", "clippy", "--workspace", "--all-targets", "--offline", "--locked", "--", "-D", "warnings"],
        ["cargo", "test", "--workspace", "--offline", "--locked"],
    ]
    for command in commands:
        result = run(command, repo, timeout=220)
        emit(result)
        if result.returncode:
            return result.returncode
    return 0


def regression_mutation(case):
    """Replace the core result for a stale check with an incorrect missing reason."""
    with tempfile.TemporaryDirectory(prefix="regression-mutation-", dir=case) as temporary:
        return test_mutant(case, Path(temporary))


def test_mutant(case, root):
    repo = root / "workspace"
    checkout(repo)
    result = run(["git", "apply", case / "candidate.diff"], repo)
    assert result.returncode == 0, result.stderr
    source = repo / CORE
    text = source.read_text()
    text, count = re.subn(r"\bfn\s+assess_check\s*\(", "fn assess_check_original(", text)
    if count != 1:
        return False, "required public assessment function not found"
    source.write_text(text + """
pub fn assess_check(
    task: &crate::task::Task,
    history: &[crate::ports::ToolExchange],
    snapshot: &crate::ports::Snapshot,
    criterion_id: &str,
) -> Option<CheckAssessment> {
    let mut result = assess_check_original(task, history, snapshot, criterion_id)?;
    if let CheckAssessment::Missing { check } = &mut result
        && check.reason == MissingReason::WorkspaceChanged
    {
        check.reason = MissingReason::NotRun;
    }
    Some(result)
}
""")
    result = run(["cargo", "test", "--offline", "--locked", "-p", "jiguang-cli", "--test",
                  "check_status", "--target-dir", root / "target"], repo, timeout=220)
    (case / "mutation.log").write_text(result.stdout + result.stderr)
    return result.returncode == 101 and "test result: FAILED" in result.stdout, "expected test failure"


def judge(case):
    repo = case / "workspace"
    paths, patch = migration.paths_and_patch(repo)
    (case / "candidate.diff").write_text(patch)
    names = {row[3:] for row in paths}
    scope = {CORE, TEST} <= names <= ALLOWED and git(repo, "rev-parse", "HEAD").strip() == PIN and all(
        row.startswith((" M ", "?? ")) and not (repo / row[3:]).is_symlink() for row in paths
    )
    exemptions = re.findall(r"^([+-])[ \t]*(#!?\[(?:allow|expect)\([^\n]+)$", patch, re.M)
    added_exemptions = Counter(text for sign, text in exemptions if sign == "+") - Counter(
        text for sign, text in exemptions if sign == "-"
    )
    lint_intact = not added_exemptions
    checks = {}
    mutation = False
    reason = "requires scope, compile and independent behavior"
    if scope:
        result = run(COMPILE, repo, timeout=150)
        emit(result)
        checks["compile"] = result.returncode
        try:
            checks["independent_behavior"] = behavior(case, holdout=True)
        except AssertionError as error:
            print(f"Independent behavioral assertion failed: {error}")
            checks["independent_behavior"] = 1
        checks["quality"] = quality(repo)
        if all(code == 0 for code in checks.values()):
            mutation, reason = regression_mutation(case)
    unchanged = (paths, patch) == migration.paths_and_patch(repo)
    result = dict(pass_=scope and lint_intact and unchanged and len(checks) == 3
                  and all(code == 0 for code in checks.values()) and mutation,
                  scope=scope, lint_intact=lint_intact, unchanged=unchanged,
                  checks=checks, mutant_killed=mutation, mutation_note=reason, paths=paths,
                  lint_exemptions_added=sorted(added_exemptions.elements()))
    result["pass"] = result.pop("pass_")
    write(case / "grade.json", result)
    print(json.dumps(result, indent=2))
    return int(not result["pass"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "behavior", "quality", "judge"))
    parser.add_argument("--case", type=Path, required=True)
    args = parser.parse_args()
    case = args.case.resolve()
    if args.action in {"behavior", "quality"} and Path.cwd() != case / "workspace":
        parser.error("Run registered checks from the case workspace.")
    if args.action == "prepare":
        prepare(case)
        return 0
    if args.action == "behavior":
        return behavior(case)
    if args.action == "quality":
        return quality(case / "workspace")
    return judge(case)


if __name__ == "__main__":
    sys.exit(main())
