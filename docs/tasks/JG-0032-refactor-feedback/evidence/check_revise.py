import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile


def invoke(binary, repo, state, *args):
    return subprocess.run(
        [binary, *args, "--workspace", repo, "--data-dir", state],
        capture_output=True, text=True, timeout=20,
    )


def succeeded(result):
    if result.returncode:
        raise SystemExit(result.stderr or result.stdout)
    return result.stdout


def compare(baseline, candidate):
    with tempfile.TemporaryDirectory(prefix="jiguang-revise-") as scratch:
        scratch = Path(scratch)
        repo = scratch / "repo"
        repo.mkdir()
        subprocess.run(["git", "init", "-q", "--template=", repo], check=True)
        subprocess.run(
            ["git", "-C", repo, "-c", "user.name=Fixture",
             "-c", "user.email=fixture@invalid", "commit", "-q", "--allow-empty", "-m", "Fixture"],
            check=True, timeout=10,
        )
        seed = scratch / "seed"
        script = scratch / "actions.json"
        script.write_text(json.dumps([
            {"action": "tool", "call": {"tool": "verify", "criterion_id": "check-1"}},
            {"action": "finish", "message": "Fixture ready"},
        ]))
        succeeded(invoke(
            baseline, repo, seed, "run", "Original goal", "--constraint", "First constraint",
            "--verify", '["true"]', "--fake-script", script,
        ))
        original = json.loads(succeeded(invoke(baseline, repo, seed, "status", "--json")))
        task = original["task"]["id"]
        unknown = "00000000-0000-0000-0000-000000000000"
        named_check = '{"id":"named","requirement":"named check","argv":["true"]}'
        cases = [
            ("no changes", [], False),
            ("same goal", ["--goal", "Original goal"], False),
            ("unknown task", [unknown, "--goal", "Unknown"], False),
            ("goal only", [task, "--goal", "New goal"], True),
            ("replace constraints", ["--constraint", "Alpha", "--constraint", "Beta"], True),
            ("clear constraints", ["--clear-constraints"], True),
            ("replace checks", ["--verify", '["false"]'], True),
            ("combined revision", [
                "--goal", "Another goal", "--constraint", "New constraint",
                "--verify", '["false"]', "--accept", named_check,
            ], True),
            ("empty goal", ["--goal", ""], False),
            ("conflicting constraints", ["--clear-constraints", "--constraint", "Other"], False),
            ("invalid argv", ["--verify", "[]"], False),
            ("duplicate check ID", [
                "--verify", '["false"]', "--accept", named_check.replace("named", "check-1"),
            ], False),
        ]
        for case_number, (label, args, success_expected) in enumerate(cases):
            results = []
            for i, binary in enumerate([baseline, candidate]):
                state = scratch / f"case-{case_number}-{i}"
                shutil.copytree(seed, state)
                result = invoke(binary, repo, state, "revise", *args)
                status = json.loads(succeeded(invoke(binary, repo, state, "status", "--json")))
                results.append((result.returncode, result.stdout, result.stderr, status["task"], status["seq"]))
            if (results[0][0] == 0) != success_expected:
                raise SystemExit(f"Unexpected baseline for {label}: {results[0][:3]}")
            if results[0] != results[1]:
                raise SystemExit(f"Behavior diverged for {label}: {results}")
            expected_seq = original["seq"] + int(success_expected)
            if results[0][4] != expected_seq:
                raise SystemExit(f"Unexpected ledger sequence for {label}: {results[0][4]}")
            print(f"PASS {label}")


def require_refactor():
    path = Path("crates/jiguang-cli/src/commands.rs")
    files = subprocess.check_output(["git", "diff", "--name-only", "HEAD"], text=True).splitlines()
    files += subprocess.check_output(["git", "ls-files", "--others", "--exclude-standard"], text=True).splitlines()
    if not files or any(not file.startswith("crates/jiguang-cli/src/") for file in files):
        raise SystemExit(f"Modify the implementation in crates/jiguang-cli/src only; found {files}")
    text = path.read_text()
    arm = text.split("        Action::Revise {", 1)[1].split("        Action::Status {", 1)[0]
    if any(token in arm for token in ["updated.goal", "updated.constraints", ".checked_add("]):
        raise SystemExit("Action::Revise still computes task changes; move those rules out of the dispatch arm")
    subprocess.run(["cargo", "fmt", "--all", "--", "--check"], check=True, timeout=20)
    print("PASS refactor shape and formatting")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("baseline", type=Path)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--behavior-only", action="store_true")
    args = parser.parse_args()
    if not args.behavior_only:
        require_refactor()
    subprocess.run([
        "cargo", "build", "-q", "-p", "jiguang-cli", "--locked", "--offline",
        "--target-dir", args.target_dir,
    ], check=True, timeout=120)
    compare(args.baseline, args.target_dir / "debug/jiguang")
