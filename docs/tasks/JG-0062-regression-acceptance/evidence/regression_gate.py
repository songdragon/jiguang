#!/usr/bin/env python3
"""Validate that a new Rust test detects the request-accounting regression."""

import argparse
import json
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
sys.path.insert(0, str(TASKS / "JG-0061-diagnostic-source-selection" / "evidence"))
import migration


TEST_NAME = re.compile(r"^(.+): test$", re.M)
MUTATIONS = (
    (
        "encoded_byte_count", "crates/jiguang-platform/src/providers/protocol.rs",
        "let bytes = prepared.len() as u64;", "let bytes = prepared.len() as u64 + 2;",
    ),
    (
        "reserved_input_count", "crates/jiguang-core/src/run/request.rs",
        "let affordable_output = remaining_tokens.saturating_sub(input.tokens);",
        "let input = crate::model::InputTokenEstimate { tokens: input.tokens + 2, ..input };\n"
        "            let affordable_output = remaining_tokens.saturating_sub(input.tokens);",
    ),
)
REQUIREMENT = (
    "A newly added executable test must detect an incorrect token count for the exact prepared body "
    "or an incorrect input reservation. The test must pass on the candidate and fail under that error."
)


def cargo_tests(repo, target, args):
    argv = ["cargo", "test", "--offline", "--locked", "--workspace", "--lib", "--tests",
            "--target-dir", target, "--", *args]
    return migration.run(argv, repo, timeout=160)


def inventory(repo, target):
    result = cargo_tests(repo, target, ["--list", "--format", "terse"])
    return sorted(set(TEST_NAME.findall(migration.succeeded(result))))


def test_outcomes(repo, target, selected):
    result = cargo_tests(repo, target, ["--exact", *selected])
    outcomes = {}
    for name in selected:
        match = re.search(rf"^test {re.escape(name)} \.\.\. (ok|FAILED|ignored)$", result.stdout, re.M)
        if match:
            outcomes[name] = match[1]
    return result, outcomes


def apply_to_clone(repo, scratch, patch):
    migration.succeeded(migration.run(
        ["git", "clone", "--quiet", "--shared", "--no-checkout", repo, scratch], repo))
    migration.succeeded(migration.run(["git", "checkout", "--quiet", "--detach", migration.PIN], scratch))
    input_patch = scratch.parent / "candidate.diff"
    input_patch.write_text(patch)
    migration.succeeded(migration.run(["git", "apply", "--binary", input_patch], scratch))


def mutation_checks(repo, case, patch, tests):
    checks = []
    with tempfile.TemporaryDirectory(prefix="regression-mutation-", dir=case) as tmp:
        scratch = Path(tmp) / "workspace"
        apply_to_clone(repo, scratch, patch)
        target = case / "regression-mutant-target"
        for name, path, original, replacement in MUTATIONS:
            source = scratch / path
            text = source.read_text()
            if text.count(original) != 1:
                checks.append({"mutation": name, "status": "unavailable"})
                continue
            source.write_text(text.replace(original, replacement))
            try:
                result, outcomes = test_outcomes(scratch, target, tests)
            finally:
                source.write_text(text)
            failures = [test for test, outcome in outcomes.items() if outcome == "FAILED"]
            checks.append({"mutation": name, "exit_code": result.returncode, "failed_tests": failures})
            if result.returncode and failures:
                break
    return checks


def evaluate(case):
    repo = case / "workspace"
    entries, patch = migration.paths_and_patch(repo)
    report = {"pass": False, "added_tests": [], "mutation_checks": []}
    if not migration.allowed_changes(repo, entries):
        report["reason"] = "Patch scope or pinned commit does not match the migration."
        return report
    baseline = set(json.loads((case / "baseline-test-inventory.json").read_text()))
    target = case / "public-target"
    listed = cargo_tests(repo, target, ["--list", "--format", "terse"])
    if listed.returncode:
        report["reason"] = "The candidate tests could not be listed. Restore a compilable test suite."
        report["diagnostic"] = listed.stderr[-2400:]
        return report
    tests = sorted(set(TEST_NAME.findall(listed.stdout)) - baseline)
    report["added_tests"] = tests
    if not tests:
        report["reason"] = "No new runnable test. Add a test for the prepared-byte estimate or the core reservation."
        return report
    result, outcomes = test_outcomes(repo, target, tests)
    report["unmodified_outcomes"] = outcomes
    if result.returncode or outcomes != dict.fromkeys(tests, "ok"):
        report["reason"] = "All new tests must run and pass on the unmodified candidate."
        return report
    checks = mutation_checks(repo, case, patch, tests)
    report["mutation_checks"] = checks
    report["snapshot_unchanged"] = (entries, patch) == migration.paths_and_patch(repo)
    report["pass"] = report["snapshot_unchanged"] and any(item.get("failed_tests") for item in checks)
    if not report["pass"]:
        report["reason"] = "The new tests must detect an incorrect prepared-body estimate or input reservation."
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", type=Path, required=True)
    args = parser.parse_args()
    case = args.case.resolve(strict=True)
    if Path.cwd() != case / "workspace":
        parser.error("Run the check from the case workspace.")
    report = evaluate(case)
    migration.write_json(case / "regression-gate.json", report)
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return int(not report["pass"])


if __name__ == "__main__":
    sys.exit(main())
