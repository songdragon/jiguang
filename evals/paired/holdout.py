#!/usr/bin/env python3
"""Calibrate or grade the frozen private engineering holdout without model traffic."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess

from judge import allow_patch
from phase_c import environment, sandbox
from shared import checkout, command, file_hash, read_json, runtime, write_json

HERE = Path(__file__).resolve().parent
RUNNER_FILES = ("holdout.py", "judge.py", "phase_c.py", "shared.py")
CASE_FILES = ("prompt.md", "probe.rs", "reference.patch", "mutant.patch")
PROBE_TARGET = "jg_holdout_probe"
CONTROLS = ("baseline", "reference", "mutant")


def match_hash(path, expected):
    if not path.is_file() or file_hash(path) != expected:
        raise ValueError(f"Frozen asset does not match: {path.name}")


def load_frozen(path, expected):
    match_hash(path, expected)
    frozen = read_json(path)
    if frozen["schema"] != 1:
        raise ValueError("Unsupported holdout manifest schema.")
    for name in RUNNER_FILES:
        match_hash(HERE / name, frozen["runner_sha256"][name])
    match_hash(path.parent / "base.tar", frozen["archive_sha256"])
    for case in frozen["cases"]:
        for name in CASE_FILES:
            match_hash(path.parent / case["assets"] / name, case["sha256"][name])
    return frozen


def prepare_environment(private_root):
    toolchain = Path(command(["rustc", "--print", "sysroot"], HERE).stdout.decode().strip()).resolve()
    cargo_home = Path(os.environ.get("CARGO_HOME", str(Path.home() / ".cargo")))
    registry = (cargo_home / "registry").resolve(strict=True)
    return {"toolchain": toolchain, "registry": registry, "private_root": private_root}


def cargo(args, repo, root, setup, log, network=False):
    env = environment(root, setup)
    driver = setup["toolchain"] / "bin" / "cargo"
    program, flag, profile, executable = sandbox(root, driver, setup)
    if not network:
        profile += " (deny network*)"
    # Prevent one grade from changing the other grades' workspaces or parent summary.
    profile += (f" (deny file-read-data file-write* (subpath {json.dumps(str(root.parent))}))"
                f" (allow file-read-data file-write* (subpath {json.dumps(str(root))}))")
    with log.open("wb") as output:
        try:
            result = subprocess.run(
                [program, flag, profile, executable, *args], cwd=repo, env=env,
                stdout=output, stderr=subprocess.STDOUT, timeout=480, check=False,
            )
            return {"status": "passed" if result.returncode == 0 else "failed",
                    "exit_code": result.returncode}
        except subprocess.TimeoutExpired:
            return {"status": "timeout", "exit_code": None}
        except OSError:
            return {"status": "launch_error", "exit_code": None}


def probe_result(command_result, output, test):
    test_ok = f"test {test} ... ok".encode()
    test_failed = f"test {test} ... FAILED".encode()
    lines = set(output.splitlines())
    if command_result["status"] in ("timeout", "launch_error"):
        return command_result["status"]
    if b"running 1 test" not in lines:
        return "missing_execution"
    if command_result["exit_code"] == 0 and test_ok in lines:
        return "passed"
    if command_result["exit_code"] != 0 and test_failed in lines:
        if b"holdout: " in output:
            return "failed"
        return "unclassified_failure"
    return "inconsistent_result"


def run_probe(case, repo, root, setup):
    file = repo / "crates" / case["package"] / "tests" / (PROBE_TARGET + ".rs")
    file.parent.mkdir(exist_ok=True)
    if file.exists() or file.is_symlink():
        raise ValueError("Probe path is unexpectedly occupied.")
    shutil.copyfile(setup["private_root"] / case["assets"] / "probe.rs", file)
    log = root / "probe.log"
    result = cargo(["test", "--locked", "--offline", "-p", case["package"],
                    "--test", PROBE_TARGET, "--", "--exact", case["test"], "--test-threads=1"],
                   repo, root, setup, log)
    return probe_result(result, log.read_bytes(), case["test"])


def structure(repo, spec):
    if spec is None:
        return None
    for rule in spec:
        source = repo / rule["path"]
        if not source.is_file() or source.is_symlink():
            return False
        text = source.read_text()
        if any(value not in text for value in rule.get("contains", ())):
            return False
        if any(value in text for value in rule.get("excludes", ())):
            return False
    return True


def grade(frozen, case, patch, root, setup, control=None):
    """Make a new checkout. Only inject the independent probe after public checks."""
    root.mkdir(mode=0o700)
    repo = root / "repo"
    checkout(setup["private_root"] / "base.tar", repo, frozen["tree"])
    scope, reason = allow_patch(repo, patch, case)
    result = {"scope": scope, "scope_reason": reason, "patch_sha256": file_hash(patch),
              "build": None, "format": None, "lint": None, "regressions": None,
              "behavior": None, "structure": None, "passed": False}
    if scope or control == "baseline":
        result["structure"] = structure(repo, case.get("structure"))
        result["build"] = cargo(["build", "--locked", "--offline", "--workspace"],
                                repo, root, setup, root / "build.log")["status"]
        if result["build"] == "passed":
            if control not in ("baseline", "mutant"):
                result["format"] = cargo(["fmt", "--all", "--", "--check"],
                                         repo, root, setup, root / "format.log")["status"]
                result["lint"] = cargo(["clippy", "--locked", "--offline", "--workspace",
                                        "--all-targets", "--", "-D", "warnings"],
                                       repo, root, setup, root / "lint.log")["status"]
                result["regressions"] = cargo(["test", "--locked", "--offline", "--workspace",
                                               "--", "--test-threads=1"],
                                              repo, root, setup, root / "regressions.log",
                                              network=True)["status"]
            result["behavior"] = run_probe(case, repo, root, setup)
        checks = ("build", "format", "lint", "regressions", "behavior")
        result["passed"] = (scope and result["structure"] is not False
                            and all(result[check] == "passed" for check in checks))
    write_json(root / "result.json", result)
    return result


def calibrate(frozen, out, setup, report):
    baseline = out / "empty.patch"
    baseline.touch()
    success = True
    for case in frozen["cases"]:
        rows = report["cases"].setdefault(case["id"], {})
        for control in CONTROLS:
            patch = (baseline if control == "baseline"
                     else setup["private_root"] / case["assets"] / (control + ".patch"))
            root = out / f"{case['id']}-{control}"
            result = grade(frozen, case, patch, root, setup, control)
            expected = case["controls"][control]
            matched = all(result[key] == value for key, value in expected.items())
            if "behavior_signal" in case.get("signals", {}).get(control, {}):
                marker = case["signals"][control]["behavior_signal"].encode()
                log = root / "probe.log"
                matched &= log.is_file() and marker in log.read_bytes()
            success &= matched
            rows[control] = {**result, "expected": matched}
            write_json(out / "summary.json", report)
            print(f"{case['id']} {control}: build={result['build']} "
                  f"behavior={result['behavior']} structure={result['structure']} "
                  f"expected={matched}", flush=True)
    return success


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--output", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--calibrate", action="store_true")
    mode.add_argument("--case")
    parser.add_argument("--patch", type=Path)
    args = parser.parse_args()
    if bool(args.case) != bool(args.patch):
        parser.error("--patch is required with --case and forbidden with --calibrate.")
    manifest = args.manifest.resolve()
    out = args.output.resolve()
    if out.is_relative_to(manifest.parent) or out.is_relative_to(HERE.parent.parent):
        parser.error("Use a new output directory outside the private assets and checkout.")
    frozen = load_frozen(manifest, args.manifest_sha256)
    setup = prepare_environment(manifest.parent)
    actual_runtime = runtime(HERE)
    if actual_runtime != frozen["runtime"]:
        raise ValueError("The installed toolchain or OS differs from the frozen runtime.")
    case = next((case for case in frozen["cases"] if case["id"] == args.case), None)
    if args.case and case is None:
        parser.error("Unknown case identifier.")
    out.mkdir(mode=0o700)
    report = {"manifest_sha256": args.manifest_sha256, "archive_sha256": frozen["archive_sha256"],
              "commit": frozen["commit"], "tree": frozen["tree"], "runtime": actual_runtime,
              "runner_sha256": frozen["runner_sha256"], "provider_requests": 0, "cases": {}}
    if args.calibrate:
        success = calibrate(frozen, out, setup, report)
    else:
        result = grade(frozen, case, args.patch.resolve(strict=True), out / "grade", setup)
        report["cases"][case["id"]] = result
        success = result["passed"]
    report["passed"] = success
    write_json(out / "summary.json", report)
    return 0 if success else 1


if __name__ == "__main__":
    raise SystemExit(main())
