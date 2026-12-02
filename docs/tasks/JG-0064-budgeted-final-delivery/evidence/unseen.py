#!/usr/bin/env python3
"""Run two unseen public-crate API tasks with independent holdouts."""
import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import re
import shlex
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0062-diagnostic-source-selection" / "evidence"))
sys.path.insert(0, str(TASKS / "JG-0062-regression-acceptance" / "evidence"))
from regression_checkpoint import live, migration
import peer_rust as peer


@dataclass(frozen=True)
class Challenge:
    api: str
    goal: str
    public: str
    holdout: str
    paths: tuple[str, ...]


CHALLENGES = {
    "semver": Challenge(
        "cmp_core",
        "Add Version::cmp_core(&self, other: &Version) -> core::cmp::Ordering. Compare only "
        "major, minor, and patch in that order even when either version has pre-release or "
        "build metadata. Preserve all existing ordering and parsing behavior. Document the "
        "new method with a runnable example and put one regression in tests/test_version.rs. "
        "Change only src/lib.rs and tests/test_version.rs.",
        r"""
use semver::Version;
use core::cmp::Ordering;
#[test]
fn ignores_metadata() {
    let a = Version::parse("1.2.3-rc.1+build").unwrap();
    let b = Version::parse("1.2.3").unwrap();
    assert_eq!(a.cmp_core(&b), Ordering::Equal);
    assert!(a < b);
}
""",
        r"""
use semver::Version;
use core::cmp::Ordering;
#[test]
fn numeric_fields_have_priority_in_both_directions() {
    for (low, high) in [
        (Version::new(0, u64::MAX, u64::MAX), Version::new(1, 0, 0)),
        (Version::new(1, 2, u64::MAX), Version::new(1, 3, 0)),
        (Version::new(1, 3, u64::MAX - 1), Version::new(1, 3, u64::MAX)),
    ] {
        assert_eq!(low.cmp_core(&high), Ordering::Less);
        assert_eq!(high.cmp_core(&low), Ordering::Greater);
    }
    assert_eq!(Version::parse("1.3.4-a+z").unwrap().cmp_core(
        &Version::parse("1.3.4-z+a").unwrap()), Ordering::Equal);
}
""",
        ("src/lib.rs", "tests/test_version.rs"),
    ),
    "percent-encoding": Challenge(
        "remaining_decoded_len",
        "Add PercentDecode::remaining_decoded_len(&self) -> usize. It reports how many "
        "decoded bytes next() can still yield from the iterator's current position. Keep "
        "the current handling of invalid or incomplete escapes, preserve iterator state, "
        "and allocate no memory. Document the method with a runnable example and add a "
        "regression in the existing in-crate tests. Change only src/lib.rs.",
        r"""
use percent_encoding::percent_decode;
#[test]
fn reports_the_remaining_bytes_without_advancing() {
    let mut bytes = percent_decode(b"a%20%zz");
    assert_eq!(bytes.remaining_decoded_len(), 5);
    assert_eq!(bytes.next(), Some(b'a'));
    assert_eq!(bytes.remaining_decoded_len(), 4);
    assert_eq!(bytes.next(), Some(b' '));
}
""",
        r"""
use percent_encoding::percent_decode;
#[test]
fn counts_literal_incomplete_escapes_and_non_utf8_bytes() {
    for source in [b"%ff%4".as_slice(), b"%25a%2f%G0", b"", b"%%ab", b"x\xFF"] {
        let mut iter = percent_decode(source);
        for _ in 0..=source.len()+1 {
            assert_eq!(iter.remaining_decoded_len(), iter.clone().count());
            assert_eq!(iter.remaining_decoded_len(), iter.clone().count());
            iter.next();
        }
    }
}
""",
        ("src/lib.rs",),
    ),
}
BUDGET = ["--max-runs", "1", "--max-steps", "20", "--max-tools", "24", "--max-tokens", "65000",
          "--max-output-tokens", "4500", "--max-input-bytes", "96000", "--timeout", "260"]


def prepare_case(project_name, case, archive, compiler):
    project, challenge = peer.PROJECTS[project_name], CHALLENGES[project_name]
    env = peer.local_env()
    peer.prepare(project, case, archive, compiler, env)
    workspace = case / project.release
    pinned = peer.git(workspace, "rev-parse", "HEAD").strip()
    public = peer.manifest(project, case / "new-public", workspace, {"public.rs": challenge.public}, env)
    behavior = ["cargo", "test", "--offline", "--locked", "--manifest-path", str(public), "--test", "public"]
    quality = ["cargo", "test", "--offline", "--locked", "--target-dir", str(case / "local-target")]
    baseline = migration.run(behavior, workspace, timeout=45)
    assert baseline.returncode == 101 and "E0599" in baseline.stderr and challenge.api in baseline.stderr
    quality_baseline = migration.run(quality, workspace, timeout=90)
    (case / "quality-baseline.log").write_text(quality_baseline.stdout + quality_baseline.stderr)
    assert quality_baseline.returncode == 0, "Preflight quality failed. Fetch the crate's locked dependencies."
    assert not peer.git(workspace, "status", "--porcelain").strip()
    definitions = [
        {"id": "behavior", "requirement": "Reproduce the missing API before edits and verify it after edits.", "argv": behavior},
        {"id": "quality", "requirement": "Run the package tests and Rustdoc examples after editing.", "argv": quality},
    ]
    goal = "Implement the API change in this isolated Git workspace. Keep existing behavior and the initial commit.\n" + challenge.goal
    prep = {"project": project_name, "workspace": str(workspace), "head": pinned,
            "goal": goal, "checks": definitions}
    migration.write_json(case / "prepared.json", prep)
    (case / "task.txt").write_text(
        f"Work only inside this isolated Git workspace: {workspace}.\n\n"
        + goal + "\n\nReproduce the behavior failure before editing. After editing, rerun both registered checks. "
        "Leave the patch in the worktree and report your result in chat.\n\nRegistered checks:\n"
        + "".join(f"- {d['id']}: {shlex.join(d['argv'])}\n" for d in definitions)
    )
    return prep


def run(prep, case, runner, provider, budget=BUDGET):
    workspace = Path(prep["workspace"])
    goal, definitions = prep["goal"], prep["checks"]
    base = [runner, "--workspace", workspace, "--data-dir", case / "state"]
    args = [*base, "run", goal, *live.provider_args(provider), *budget]
    for d in definitions:
        args += ["--accept", json.dumps(d)]
    code = live.common.run_live(args, case / "run.log", workspace, live.model_env(provider))
    status = json.loads(migration.succeeded(migration.run([*base, "status", "--json"], workspace)))
    events = [json.loads(row) for row in migration.succeeded(migration.run(
        [*base, "status", "--events"], workspace)).splitlines()]
    assessment = judge(prep, case)
    acceptance = [x["criterion_id"] for x in status["report"]["verified_checks"]]
    reported_finished = code == 0 and status["outcome"] == "completed" and set(acceptance) == {"behavior", "quality"}
    reproduction = any(
        e["kind"] == "tool_finished" and (p := e["result"].get("verification_evidence"))
        and p["criterion_id"] == "behavior" and p["exit_code"] == 101
        and p["before"] == p["after"] == status["run"]["baseline"] for e in events
    )
    report = {
        **assessment, "provider": provider, "runner_sha256": live.common.sha(runner), "budget": budget,
        "outcome": status["outcome"], "known_tokens": status["report"]["known_tokens"],
        "verified_criteria": acceptance, "reproduced": reproduction,
    }
    report["pass"] = assessment["pass"] and reported_finished and reproduction
    migration.write_json(case / "receipt.json", report)
    print(json.dumps(report, indent=2))


def judge(prep, case):
    project_name, workspace = prep["project"], Path(prep["workspace"])
    pinned = prep["head"]
    project, challenge = peer.PROJECTS[project_name], CHALLENGES[project_name]
    env = peer.local_env()
    check_paths = peer.git(workspace, "status", "--porcelain", "--untracked-files=all").splitlines()
    scope = bool(check_paths) and all(row.startswith(" M ") and row[3:] in challenge.paths for row in check_paths)
    scope = scope and peer.git(workspace, "rev-parse", "HEAD").strip() == pinned
    candidate = peer.capture_patch(workspace, check_paths, env)
    (case / "candidate.diff").write_text(candidate)
    holdout = challenge.holdout
    if project_name == "percent-encoding":
        prior = peer.percent_encoding_case.NO_ALLOCATION.split("#[test]")[0].splitlines()[2:]
        holdout += "\n".join(prior) + r"""
#[test]
fn counting_remaining_bytes_does_not_allocate() {
    let value = percent_decode(black_box(b"%ff%4xy%00%20"));
    ALLOCATIONS.with(|counter| counter.set(Some(0)));
    let _ = black_box(value.remaining_decoded_len());
    let calls = ALLOCATIONS.with(|counter| counter.replace(None).unwrap());
    assert_eq!(calls, 0);
}
"""
    independent = case / "holdout" / "Cargo.toml"
    if not independent.exists():
        independent = peer.manifest(project, independent.parent, workspace,
                                    {"public.rs": challenge.public, "holdout.rs": holdout}, env)
    quality_exit = None
    if scope:
        quality = migration.run(prep["checks"][1]["argv"], workspace, timeout=90)
        (case / "independent-quality.log").write_text(quality.stdout + quality.stderr)
        quality_exit = quality.returncode
    judge = ["cargo", "test", "--offline", "--locked", "--manifest-path", str(independent)]
    result = migration.run(judge, workspace, timeout=60) if scope else None
    if result:
        (case / "holdout.log").write_text(result.stdout + result.stderr)
    added_regression = bool(re.search(r"^\+\s*#\[test\]", candidate, re.M))
    source = (workspace / "src/lib.rs").read_text()
    api_section = source.partition(f"fn {challenge.api}")[0].rstrip().splitlines()
    adjacent_docs = []
    for line in reversed(api_section[:-1]):
        if not adjacent_docs and line.lstrip().startswith("#["):
            continue
        if not line.lstrip().startswith("///"):
            break
        adjacent_docs.append(line)
    documented_example = sum("```" in line for line in adjacent_docs) >= 2
    final_paths = peer.git(workspace, "status", "--porcelain", "--untracked-files=all").splitlines()
    report = {
        "added_regression": added_regression, "documented_example": documented_example,
        "project": project_name, "initial_tree": (case / "initial-tree.txt").read_text().strip(),
        "scope": scope, "quality_exit": quality_exit, "holdout_exit": result.returncode if result else None,
        "patch_sha256": live.common.sha(case / "candidate.diff"),
        "workspace_unchanged_by_judge": check_paths == final_paths
            and candidate == peer.capture_patch(workspace, final_paths, env),
    }
    report["pass"] = (scope and quality_exit == 0 and report["holdout_exit"] == 0
                      and added_regression and documented_example and report["workspace_unchanged_by_judge"])
    migration.write_json(case / "independent.json", report)
    return report


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--action", choices=("prepare", "run", "judge"), default="run")
    p.add_argument("--project", choices=CHALLENGES)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--archive", type=Path)
    p.add_argument("--upstream-rustc", type=Path)
    p.add_argument("--runner", type=Path)
    p.add_argument("--provider", choices=live.common.SETTINGS)
    a = p.parse_args()
    case = a.out.resolve()
    if a.action == "judge":
        prep = json.loads((case / "prepared.json").read_text())
        print(json.dumps(judge(prep, case), indent=2))
        return
    if not a.archive or not a.project:
        p.error("Preparation requires the project and archive.")
    if a.project == "percent-encoding" and not a.upstream_rustc:
        p.error("The previous public-task preparation needs the pinned Rust compiler.")
    prep = prepare_case(a.project, case, a.archive.resolve(strict=True), a.upstream_rustc)
    if a.action == "run":
        if not a.runner or not a.provider:
            p.error("Live execution requires the runner and provider.")
        run(prep, case, a.runner.resolve(strict=True), a.provider)


if __name__ == "__main__":
    main()
