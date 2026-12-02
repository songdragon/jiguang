"""Prepare or independently judge the same published Rust task for an interactive agent."""

import argparse
import hashlib
from pathlib import Path
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[4] / "evals"))
from rust_project import PROJECTS, PARSE_TYPES, percent_encoding_case
from rust_project import documented_prefix_parsers, git, local_env, run, write_documentation_check


def manifest(project, verifier, workspace, test_sources, env):
    verifier.mkdir()
    tests = verifier / "tests"
    tests.mkdir()
    path = verifier / "Cargo.toml"
    features = ""
    dependency_options = ""
    if project.crate == "percent-encoding":
        features = '[features]\ndefault = ["std"]\nstd = ["percent-encoding/std"]\n'
        dependency_options = ", default-features = false"
    path.write_text(
        '[package]\nname = "coding-task-verifier"\nversion = "0.0.0"\n'
        f'edition = "2021"\n{features}[dependencies]\n'
        f'{project.crate} = {{ path = {json.dumps(str(workspace))}{dependency_options} }}\n'
    )
    for name, source in test_sources.items():
        (tests / name).write_text(source)
    subprocess.run(["cargo", "generate-lockfile", "--offline", "--manifest-path", str(path)],
                   cwd=verifier, env=env, check=True, timeout=25)
    return path


def configure_checks(project, workspace, verifier, cargo_manifest, compiler):
    test = ["cargo", "test", "--offline", "--locked", "--manifest-path", str(cargo_manifest)]
    public = [*test, "--test", "public"]
    if project.crate == "percent-encoding":
        msrv = verifier / "check_msrv.py"
        msrv.write_text(percent_encoding_case.MSRV_CHECK)
        return {
            "Default features": public,
            "No default features": [*test, "--no-default-features", "--test", "public"],
            "Documentation tests": ["cargo", "test", "--doc", "--offline", "--locked",
                                    "--manifest-path", str(workspace / "Cargo.toml"),
                                    "--target-dir", str(verifier / "doc-target")],
            "Rust 1.51.0": [sys.executable, "-I", str(msrv), str(compiler), str(verifier)],
        }
    docs = verifier / "check_parse_docs.py"
    write_documentation_check(docs)
    noisy = verifier / "noisy_check.py"
    noisy.write_bytes(Path(__file__).with_name("noisy_check.py").read_bytes())
    return {
        "Behavior": [sys.executable, "-I", str(noisy), *public],
        "Documentation": [sys.executable, "-I", str(docs)],
    }


def prepare(project, case, archive, compiler, env):
    if hashlib.sha256(archive.read_bytes()).hexdigest() != project.sha256:
        raise SystemExit("Archive checksum does not match the published release.")
    case.mkdir(mode=0o700)
    subprocess.run(["tar", "-xf", str(archive)], cwd=case, env=env, check=True, timeout=15)
    workspace = case / project.release
    git(workspace, "init", "--quiet", "--template=")
    git(workspace, "add", "--all")
    git(workspace, "-c", "user.name=Jiguang Eval", "-c", "user.email=eval@example.invalid",
        "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "commit", "-qm", "Published release")
    initial_tree = git(workspace, "rev-parse", "HEAD^{tree}").strip()
    (case / "initial-tree.txt").write_text(initial_tree + "\n")
    verifier = case / "public-verifier"
    cargo_manifest = manifest(project, verifier, workspace, {"public.rs": project.public}, env)
    checks = configure_checks(project, workspace, verifier, cargo_manifest, compiler)
    baseline = case / "baseline.log"
    status = run(next(iter(checks.values())), baseline, workspace, env, 60)
    output = baseline.read_text()
    expected = "test result: FAILED" in output
    if project.missing_api:
        expected = "error[E0432]" in output and project.missing_api in output
    if status != 101 or not expected:
        raise SystemExit(f"Baseline failed for an unexpected reason. See {case / 'baseline.log'}.")
    (case / "task.txt").write_text(
        f"Work in the isolated {project.crate} Git workspace at {workspace}. "
        f"Change only {', '.join(sorted(project.paths))}. Keep the original commit. Report your result in chat. "
        "Use only this worktree and the public verifier named below. "
        "The evaluator will independently check the final patch.\n\n"
        + project.goal + "\n\n"
        + "Run these registered acceptance commands from the worktree root.\n"
        + "".join(f"{name}: {shlex.join(argv)}\n" for name, argv in checks.items())
    )
    print(f"Prepared worktree and task at {case}")


def capture_patch(workspace, paths, env):
    options = ["--no-ext-diff", "--no-textconv", "--binary"]
    patch = git(workspace, "diff", *options, "HEAD")
    for name in (line[3:] for line in paths if line.startswith("?? ")):
        addition = subprocess.run(
            ["git", "diff", "--no-index", *options, "--", os.devnull, name],
            cwd=workspace, env=env, text=True, capture_output=True, timeout=10,
        )
        if addition.returncode != 1:
            raise SystemExit(f"Could not record the new file {name}: {addition.stderr.strip()}")
        patch += addition.stdout
    return patch


def expected_status(project, paths):
    permitted = {" M": {" M", "M ", "MM"}, "??": {"??", "A ", "AM"}}
    return {line[3:] for line in paths} == set(project.paths) and all(
        line[:2] in permitted[project.paths[line[3:]]] for line in paths
    )


def independent_checks(project, case, workspace, compiler, env):
    test_sources = {"public.rs": project.public, "holdout.rs": project.holdout}
    if project.crate == "percent-encoding":
        test_sources["no_allocation.rs"] = percent_encoding_case.NO_ALLOCATION
    with tempfile.TemporaryDirectory(prefix="independent-", dir=case) as scratch:
        verifier = Path(scratch) / "judge"
        cargo_manifest = manifest(project, verifier, workspace, test_sources, env)
        if project.crate == "semver":
            # Use original integration tests without the release's benchmark dependencies.
            for name in git(workspace, "ls-tree", "-r", "--name-only", "HEAD", "tests").splitlines():
                target = verifier / name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(git(workspace, "show", f"HEAD:{name}"))
        test = ["cargo", "test", "--offline", "--locked", "--manifest-path", str(cargo_manifest)]
        output = case / "independent.log"
        exit_code = run(test, output, verifier, env, 90)
        counts = re.findall(r"test result: ok\. (\d+) passed;", output.read_text())
        result = {"independent_exit": exit_code, "independent_tests_passed": sum(map(int, counts))}
        if project.crate == "semver":
            docs = documented_prefix_parsers((workspace / "src/lib.rs").read_text())
            return {**result, "documented_items": docs, "docs_ok": docs == list(PARSE_TYPES)}
        checks = configure_checks(project, workspace, verifier, cargo_manifest, compiler)
        no_default = run([*test, "--no-default-features"], case / "independent-no-default.log", verifier, env, 90)
        doctest = run(checks["Documentation tests"], case / "independent-doctest.log", workspace, env, 90)
        msrv = run(checks["Rust 1.51.0"], case / "independent-msrv.log", workspace, env, 90)
        rustdoc = run(
            ["cargo", "rustdoc", "--offline", "--locked", "--manifest-path", str(workspace / "Cargo.toml"),
             "--target-dir", str(verifier / "doc-target"), "--", "-D", "rustdoc::broken_intra_doc_links"],
            case / "independent-rustdoc.log", verifier, env, 90,
        )
        docs = percent_encoding_case.documented_items(verifier / "doc-target/doc/percent_encoding") if rustdoc == 0 else []
        return {**result, "documented_items": docs, "docs_ok": doctest == 0 and len(docs) == 4,
                "no_default_exit": no_default, "msrv_exit": msrv, "rustdoc_exit": rustdoc}


def judge(project, case, compiler, env):
    workspace = case / project.release
    initial_tree = (case / "initial-tree.txt").read_text().strip()
    paths = git(workspace, "status", "--porcelain", "--untracked-files=all").splitlines()
    scope_ok = expected_status(project, paths)
    scope_ok &= all((workspace / name).is_file() and not (workspace / name).is_symlink()
                    for name in project.paths)
    scope_ok &= git(workspace, "rev-parse", "HEAD^{tree}").strip() == initial_tree
    patch = capture_patch(workspace, paths if scope_ok else [], env)
    (case / "peer-candidate.diff").write_text(patch)
    results = independent_checks(project, case, workspace, compiler, env) if scope_ok else {}
    final_paths = git(workspace, "status", "--porcelain", "--untracked-files=all").splitlines()
    snapshot_unchanged = (paths == final_paths
                          and git(workspace, "rev-parse", "HEAD^{tree}").strip() == initial_tree)
    if scope_ok:
        snapshot_unchanged &= patch == capture_patch(workspace, final_paths, env)
    accepted = (scope_ok and results["independent_exit"] == 0 and results["docs_ok"]
                and results.get("no_default_exit", 0) == results.get("msrv_exit", 0) == 0
                and snapshot_unchanged)
    receipt = {"source": project.release, "archive_sha256": project.sha256, "initial_tree": initial_tree,
               "scope_ok": scope_ok, "snapshot_unchanged": snapshot_unchanged,
               **results,
               "patch_sha256": hashlib.sha256(patch.encode()).hexdigest(), "pass": accepted}
    result = json.dumps(receipt, ensure_ascii=False, indent=2) + "\n"
    (case / "peer-receipt.json").write_text(result)
    print(result, end="")
    return 0 if accepted else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "judge"))
    parser.add_argument("--case", type=Path, required=True)
    parser.add_argument("--project", choices=PROJECTS, default="semver")
    parser.add_argument("--archive", type=Path)
    parser.add_argument("--upstream-rustc", type=Path)
    args = parser.parse_args()
    env = local_env()
    if "HOME" in os.environ:
        env["HOME"] = os.environ["HOME"]
    project = PROJECTS[args.project]
    compiler = None
    if args.project == "percent-encoding":
        if args.upstream_rustc is None:
            parser.error("--upstream-rustc is required for percent-encoding")
        compiler = args.upstream_rustc.resolve(strict=True)
        version = subprocess.check_output([compiler, "--version"], env=env, text=True, timeout=10)
        if version.split()[:2] != ["rustc", percent_encoding_case.MSRV]:
            parser.error(f"Expected rustc {percent_encoding_case.MSRV}")
    if args.action == "prepare":
        if args.archive is None:
            parser.error("--archive is required to prepare a fresh case")
        prepare(project, args.case.resolve(), args.archive.resolve(strict=True), compiler, env)
        return 0
    return judge(project, args.case.resolve(strict=True), compiler, env)


if __name__ == "__main__":
    sys.exit(main())
