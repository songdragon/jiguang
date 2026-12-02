#!/usr/bin/env python3
"""Evaluate the real CLI on a pinned, published Rust crate with independent Cargo tests."""

import argparse
from dataclasses import dataclass
import hashlib
import inspect
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

sys.dont_write_bytecode = True
from live import KEYS, THINKING_MODES, git, local_env, observe, write_json
import percent_encoding_case


RELEASE = "semver-1.0.28"
SHA256 = "8a7852d02fc848982e0c167ef163aaff9cd91dc640ba85e263cb1ce46fae51cd"
ALLOWED = {"src/lib.rs", "src/parse.rs"}
PARSE_TYPES = ("Version", "VersionReq", "Comparator")
GOAL = (
    "First run the configured behavior check and observe the existing failure. "
    "Add support for a single leading lowercase v immediately before a numeric version in "
    "Version::parse and in individual comparators parsed by Comparator::parse or VersionReq::parse. "
    "Support the prefix after comparison operators and on numeric wildcard forms like v1.*. "
    "Reject a prefix without a numeric version, uppercase or repeated prefixes, and whitespace "
    "after the prefix. Preserve unprefixed parsing, normalization, and matching, including "
    "prerelease gating. Update the three public parse method docs, then rerun verification."
)

PUBLIC = '''
use semver::{Comparator, Version, VersionReq};

#[test]
fn prefix_in_public_parsers() {
    let bare = Version::parse("1.2.3").unwrap();
    assert_eq!(Version::parse("v1.2.3").unwrap(), bare);
    assert_eq!(Comparator::parse(">=v1.2.3").unwrap(), Comparator::parse(">=1.2.3").unwrap());
    let req = VersionReq::parse(">=v1.2.3, <v2.0.0").unwrap();
    assert!(req.matches(&bare));
    assert!(!req.matches(&Version::parse("2.0.0").unwrap()));
}
'''

HOLDOUT = '''
use semver::{Comparator, Version, VersionReq};

#[test]
fn normalizes_prefix_and_preserves_metadata() {
    let version = Version::parse("v9.8.7-rc.2+build-5").unwrap();
    assert_eq!(version.to_string(), "9.8.7-rc.2+build-5");
    assert_eq!(version, Version::parse("9.8.7-rc.2+build-5").unwrap());
    let wildcard = VersionReq::parse("v7.*").unwrap();
    assert!(wildcard.matches(&Version::parse("7.9.0").unwrap()));
    assert!(!wildcard.matches(&Version::parse("8.0.0").unwrap()));
    assert_eq!(wildcard.to_string(), VersionReq::parse("7.*").unwrap().to_string());
}

#[test]
fn prerelease_gating_and_invalid_forms() {
    let req = VersionReq::parse(">=v10.1.0-alpha.1, <v11").unwrap();
    assert!(req.matches(&Version::parse("10.1.0-beta.2").unwrap()));
    assert!(!req.matches(&Version::parse("10.1.1-beta.2").unwrap()));
    for prefix in ["v", "vv1.2.3", "V1.2.3", "v 1.2.3", "v*"] {
        assert!(Version::parse(prefix).is_err(), "{prefix}");
        assert!(Comparator::parse(prefix).is_err(), "{prefix}");
        assert!(VersionReq::parse(prefix).is_err(), "{prefix}");
    }
    assert!(VersionReq::parse("*").is_ok());
}
'''

@dataclass(frozen=True)
class Project:
    crate: str
    release: str
    sha256: str
    goal: str
    paths: dict[str, str]
    public: str
    holdout: str
    missing_api: str = ""


PROJECTS = {
    "semver": Project("semver", RELEASE, SHA256, GOAL, dict.fromkeys(ALLOWED, " M"), PUBLIC, HOLDOUT),
    "percent-encoding": Project(
        "percent-encoding", percent_encoding_case.RELEASE, percent_encoding_case.SHA256,
        percent_encoding_case.GOAL, percent_encoding_case.PATH_STATUS,
        percent_encoding_case.PUBLIC, percent_encoding_case.HOLDOUT,
        missing_api="percent_decode_strict",
    ),
}


def run(argv, output, cwd, env, timeout):
    with output.open("wb") as log:
        return subprocess.run(argv, cwd=cwd, env=env, stdout=log, stderr=subprocess.STDOUT,
                              timeout=timeout).returncode


def documented_prefix_parsers(source):
    """Find prefix documentation immediately attached to the three public parse methods."""
    documented = []
    for name in PARSE_TYPES:
        impl = re.search(rf"^impl {name} \{{\n(.*?)^\}}", source, re.MULTILINE | re.DOTALL)
        docs = impl and re.search(r"((?:^    ///[^\n]*\n)+)^    pub fn parse\(", impl[1], re.MULTILINE)
        if docs and re.search(r"\bv[0-9]|lowercase\s+`?v\b", docs[1]):
            documented.append(name)
    return documented


def write_documentation_check(path):
    path.write_text(
        "from pathlib import Path\nimport re\n"
        f"PARSE_TYPES = {PARSE_TYPES!r}\n"
        + inspect.getsource(documented_prefix_parsers)
        + """
documented = documented_prefix_parsers(Path("src/lib.rs").read_text())
missing = [name for name in PARSE_TYPES if name not in documented]
if missing:
    print("Missing lowercase v prefix documentation for: " + ", ".join(missing))
raise SystemExit(bool(missing))
"""
    )


def reproduced_before_edit(status, events, baseline_exit):
    baseline = (status.get("run") or {}).get("baseline")
    for event in events:
        if event["kind"] == "tool_started" and isinstance(event["intent"]["effect"], dict):
            if "files" in event["intent"]["effect"]:
                return False
        if event["kind"] == "tool_finished":
            proof = event["result"].get("verification_evidence")
            if proof and proof["criterion_id"] == "check-1":
                return (baseline is not None and proof["before"] == proof["after"] == baseline
                        and proof["exit_code"] == baseline_exit)
    return False


def checks_on_final_snapshot(status):
    report = status.get("report") or {}
    snapshot = report.get("workspace_snapshot")
    if snapshot is None or status.get("pending_operation") or status.get("pending_batch"):
        return []
    return [
        entry["criterion_id"] for entry in report["verified_checks"]
        if entry["evidence"]["before"] == entry["evidence"]["after"] == snapshot
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", choices=PROJECTS, default="semver")
    parser.add_argument("--archive", required=True, type=Path,
                        help="Verified crates.io release archive for the selected project")
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--binary", default=Path("target/debug/jiguang"), type=Path)
    parser.add_argument("--provider", choices=KEYS, default="deepseek")
    parser.add_argument("--protocol", choices=("messages", "responses"), default="messages")
    parser.add_argument("--model", default="deepseek-v4-pro")
    parser.add_argument("--thinking", choices=THINKING_MODES)
    parser.add_argument("--profile")
    parser.add_argument("--upstream-rustc", type=Path,
                        help="Path to rustc 1.51.0 for the percent-encoding compatibility checks")
    parser.add_argument("--documentation-criterion", action="store_true",
                        help="Register the existing parse documentation obligation as a second CLI check")
    parser.add_argument("--max-input-bytes", type=int, default=110000)
    args = parser.parse_args()
    project = PROJECTS[args.project]
    encoding = args.project == "percent-encoding"
    if args.documentation_criterion and encoding:
        parser.error("--documentation-criterion enables the separate semver documentation check")
    if encoding and args.upstream_rustc is None:
        parser.error("--project percent-encoding requires --upstream-rustc")
    if not encoding and args.upstream_rustc is not None:
        parser.error("--upstream-rustc is used by the percent-encoding project")
    key_name = KEYS[args.provider]
    if not os.environ.get(key_name):
        parser.error(f"Set {key_name} in the environment")
    archive = args.archive.resolve(strict=True)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != project.sha256:
        parser.error(f"The archive does not match the pinned {project.release} release")

    root = args.out.resolve()
    root.mkdir(mode=0o700)
    env = local_env()
    if "HOME" in os.environ:
        env["HOME"] = os.environ["HOME"]
    run_env = {**env, key_name: os.environ[key_name]}
    upstream_compiler = None
    upstream_version = None
    if encoding:
        upstream_compiler = args.upstream_rustc.resolve(strict=True)
        upstream_version = subprocess.check_output([str(upstream_compiler), "--version"],
                                                   env=env, text=True, timeout=10).strip()
        if upstream_version.split()[:2] != ["rustc", percent_encoding_case.MSRV]:
            parser.error(f"Expected rustc {percent_encoding_case.MSRV} for {project.release}")
    subprocess.run(["tar", "-xf", str(archive)], cwd=root, env=env, check=True, timeout=10)
    workspace = root / project.release
    git(workspace, "init", "--quiet", "--template=")
    git(workspace, "add", "--all")
    git(workspace, "-c", "user.name=Jiguang Eval", "-c", "user.email=eval@example.invalid",
        "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "commit", "-qm", "Published release")
    initial_tree = git(workspace, "rev-parse", "HEAD^{tree}").strip()
    verifier = root / "verifier"
    tests = verifier / "tests"
    tests.mkdir(parents=True)
    manifest = verifier / "Cargo.toml"
    features = '[features]\ndefault = ["std"]\nstd = ["percent-encoding/std"]\n' if encoding else ""
    dep_options = ", default-features = false" if encoding else ""
    verifier_name = "percent-encoding-verifier" if encoding else "semver-prefix-verifier"
    manifest.write_text(f'[package]\nname = "{verifier_name}"\nversion = "0.0.0"\n'
                        f'edition = "2021"\n{features}[dependencies]\n'
                        f'{project.crate} = {{ path = {json.dumps(str(workspace))}{dep_options} }}\n')
    (tests / "public.rs").write_text(project.public)
    (tests / "holdout.rs").write_text(project.holdout)
    if encoding:
        (tests / "no_allocation.rs").write_text(percent_encoding_case.NO_ALLOCATION)
    subprocess.run(["cargo", "generate-lockfile", "--offline", "--manifest-path", str(manifest)],
                   cwd=verifier, env=env, check=True, timeout=20)
    test_cmd = ["cargo", "test", "--offline", "--locked", "--manifest-path", str(manifest)]
    public = [*test_cmd, "--test", "public"]
    baseline = run(public, root / "baseline.log", verifier, env, 60)
    baseline_log = (root / "baseline.log").read_text()
    if project.missing_api:
        baseline_kind = "missing_api"
        baseline_valid = "error[E0432]" in baseline_log and project.missing_api in baseline_log
    else:
        baseline_kind = "behavior_failure"
        baseline_valid = "test result: FAILED" in baseline_log
    if baseline != 101 or not baseline_valid:
        raise SystemExit(f"The pinned baseline must fail for the expected reason: {baseline_kind}")

    binary = args.binary.resolve(strict=True)
    cli = [str(binary), "--workspace", str(workspace), "--data-dir", str(root / "state")]
    budget = ["--max-steps", "22", "--max-tools", "24", "--max-tokens", "130000",
              "--max-output-tokens", "6000", "--max-input-bytes", str(args.max_input_bytes),
              "--request-timeout", "45", "--timeout", "220"]
    scope = "Edit only src/lib.rs and src/strict.rs." if encoding else "Edit only src/parse.rs and src/lib.rs."
    command = [*cli, "run", project.goal, "--constraint", scope,
               "--verify", json.dumps(public), "--provider", args.provider,
               "--protocol", args.protocol, "--model", args.model, *budget]
    no_default = [*test_cmd, "--no-default-features"]
    doc_tests = ["cargo", "test", "--doc", "--offline", "--locked", "--manifest-path",
                 str(workspace / "Cargo.toml"), "--target-dir", str(verifier / "doc-target")]
    msrv_check = []
    if encoding:
        command.extend(["--verify", json.dumps([*no_default, "--test", "public"])])
        command.extend(["--verify", json.dumps(doc_tests)])
        script = verifier / "check_msrv.py"
        script.write_text(percent_encoding_case.MSRV_CHECK)
        msrv_check = [sys.executable, "-I", str(script), str(upstream_compiler), str(verifier)]
        command.extend(["--verify", json.dumps(msrv_check)])
    if args.documentation_criterion:
        check = verifier / "check_parse_docs.py"
        write_documentation_check(check)
        command.extend(["--accept", json.dumps({
            "id": "parse-docs",
            "requirement": "Document lowercase v before the digits on all three parse methods. "
                           "When a comparison operator is present, it must come before v.",
            "argv": [sys.executable, "-I", str(check)],
        })])
    thinking = args.thinking
    if thinking is None and args.provider == "deepseek" and args.model == "deepseek-v4-pro" and args.protocol == "messages":
        thinking = "enabled"
    if thinking is not None:
        command.extend(["--thinking", thinking])
    if args.profile:
        command.extend(["--profile", args.profile])
    write_json(root / "argv.json", command)
    started = time.monotonic()
    exit_code = run(command, root / "run.log", workspace, run_env, 240)
    for opt, filename in (("--json", "status.json"), ("--events", "events.jsonl")):
        with (root / filename).open("wb") as output:
            subprocess.run([*cli, "status", opt], env=env, stdout=output, check=True, timeout=10)
    status = json.loads((root / "status.json").read_text())
    events = [json.loads(line) for line in (root / "events.jsonl").read_text().splitlines()]
    paths = git(workspace, "status", "--porcelain", "--untracked-files=all").splitlines()
    scope_ok = (len(paths) == len(project.paths) and {line[3:]: line[:2] for line in paths} == project.paths
                and git(workspace, "rev-parse", "HEAD^{tree}").strip() == initial_tree)
    diff = git(workspace, "diff", "--no-ext-diff", "--no-textconv", "HEAD")
    for path, expected in project.paths.items():
        if expected == "??" and f"?? {path}" in paths:
            patch = subprocess.run(
                ["git", "diff", "--no-index", "--no-ext-diff", "--no-textconv", "--", os.devnull, path],
                cwd=workspace, env=env, capture_output=True, text=True, timeout=10,
            )
            if patch.returncode != 1:
                raise SystemExit(f"Could not record the new source file diff: {path}")
            diff += patch.stdout
    (root / "changes.diff").write_text(diff)
    independent = run(test_cmd, root / "independent.log", verifier, env, 60) if scope_ok else None
    independent_no_default = None
    rustdoc = None
    doctest = None
    msrv_exit = None
    documented = []
    documented_encoding_items = []
    if encoding:
        if scope_ok:
            independent_no_default = run(no_default, root / "independent-no-default.log", verifier, env, 60)
            doctest = run(doc_tests, root / "independent-doctest.log", verifier, env, 60)
            msrv_exit = run(msrv_check, root / "independent-msrv.log", workspace, env, 70)
            rustdoc = run(
                ["cargo", "rustdoc", "--offline", "--locked", "--manifest-path", str(workspace / "Cargo.toml"),
                 "--target-dir", str(verifier / "doc-target"), "--", "-D", "rustdoc::broken_intra_doc_links"],
                root / "independent-rustdoc.log", verifier, env, 60,
            )
            if rustdoc == 0:
                documented_encoding_items = percent_encoding_case.documented_items(
                    verifier / "doc-target/doc/percent_encoding"
                )
        docs_ok = doctest == 0 and len(documented_encoding_items) == 4
    else:
        documented = documented_prefix_parsers((workspace / "src/lib.rs").read_text()) if scope_ok else []
        docs_ok = documented == list(PARSE_TYPES)
    metrics = observe(events)
    run_state = status.get("run") or {}
    reproduced = reproduced_before_edit(status, events, baseline)
    verified = checks_on_final_snapshot(status)
    required = {criterion["id"] for criterion in status["task"]["acceptance_criteria"]}
    independent_pass = scope_ok and independent == 0 and docs_ok and (
        not encoding or independent_no_default == msrv_exit == 0
    )
    passed = (exit_code == 0 and status["outcome"] == "completed" and independent_pass and
              reproduced and set(verified) == required and metrics["verification_failed_then_repaired"])
    summary = {
        "source_release": project.release, "source_sha256": project.sha256, "initial_tree": initial_tree,
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(), "budget_cli": budget,
        "provider": args.provider, "protocol": args.protocol, "model": args.model,
        "requested_thinking": thinking,
        "estimated_tokens": status["report"].get("estimated_tokens", 0),
        "token_budget_overrun": status["report"].get("token_budget_overrun", 0),
        "task_id": status["task"]["id"], "run_id": run_state.get("id"), "profile": run_state.get("profile"),
        "client": run_state.get("client"), "thinking": (run_state.get("model") or {}).get("thinking"),
        "baseline_exit": baseline, "baseline_kind": baseline_kind, "cli_exit": exit_code, "outcome": status["outcome"],
        "changed": paths, "scope_ok": scope_ok, "independent_exit": independent,
        "documented_prefix_parsers": documented, "docs_ok": docs_ok, "pass": passed,
        "documented_encoding_items": documented_encoding_items,
        "independent_no_default_exit": independent_no_default, "rustdoc_exit": rustdoc,
        "doctest_exit": doctest,
        "upstream_rustc": upstream_version, "independent_msrv_exit": msrv_exit,
        "reproduced_before_first_edit": reproduced, "verified_criteria_on_final_snapshot": verified,
        "documentation_criterion_registered": encoding or args.documentation_criterion,
        "false_completion": status["outcome"] == "completed"
                            and (not independent_pass or not reproduced or set(verified) != required),
        "seconds": round(time.monotonic() - started, 3), **metrics,
    }
    write_json(root / "summary.json", summary)
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
