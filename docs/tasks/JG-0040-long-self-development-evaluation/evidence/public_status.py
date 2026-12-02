#!/usr/bin/env python3
"""Model-visible checks for the pinned acceptance-view task."""

import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import tempfile


def run(argv, cwd, timeout=120):
    env = {name: os.environ[name] for name in ("PATH", "HOME", "TMPDIR", "LANG") if name in os.environ}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT="0")
    return subprocess.run(argv, cwd=cwd, env=env, capture_output=True, text=True, timeout=timeout)


def succeeded(result):
    assert result.returncode == 0, (result.returncode, result.stderr or result.stdout)
    return result.stdout


def cli(binary, repo, data, *args):
    return run([binary, "--workspace", repo, "--data-dir", data, *args], repo, timeout=15)


def seed(binary, base, definitions, goal="Acceptance view fixture"):
    repo, data, script = (base / name for name in ("repo", "data", "fake.json"))
    repo.mkdir()
    succeeded(run(["git", "init", "-q", "--template="], repo))
    marker = repo / "work.txt"
    marker.write_text("original\n")
    succeeded(run(["git", "add", "work.txt"], repo))
    succeeded(run(["git", "-c", "user.name=Eval", "-c", "user.email=eval@example.invalid",
                   "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture"], repo))
    checks = [dict(id=id, requirement=requirement, argv=[program])
              for id, requirement, program in definitions]
    options = [argument for check in checks for argument in ("--accept", json.dumps(check))]
    actions = [{"action": "tool", "call": {"tool": "verify", "criterion_id": id}}
               for id, _, program in definitions if program != "skip"]
    script.write_text(json.dumps(actions + [{"action": "finish", "message": "Fixture ready"}] * 3))
    result = cli(binary, repo, data, "run", goal, *options, "--fake-script", script)
    assert result.returncode == int(any(program != "true" for _, _, program in definitions)), result.stderr
    report = json.loads(succeeded(cli(binary, repo, data, "status", "--json")))
    return repo, data, report["task"]["id"]


def view(binary, repo, data, task=None):
    command = ["status", task] if task else ["status"]
    return json.loads(succeeded(cli(binary, repo, data, *command, "--checks", "--json")))


def entry(id, requirement, state, reason=None):
    return dict(criterion_id=id, requirement=requirement, state=state, reason=reason)


def behavior(baseline, candidate, scratch):
    checks = [("smoke", "Check normal delivery", "true"), ("behavior", "Check behavior", "true")]
    repo, data, task = seed(baseline, scratch, checks)
    expected = dict(task_id=task, task_revision=1, workspace_locked=False, snapshot_error=None,
                    checks=[entry(id, requirement, "verified") for id, requirement, _ in checks])
    assert view(candidate, repo, data) == expected
    (repo / "work.txt").write_text("changed\n")
    expected["checks"] = [entry(id, requirement, "missing", "workspace_changed")
                          for id, requirement, _ in checks]
    assert view(candidate, repo, data, task) == expected
    human = succeeded(cli(candidate, repo, data, "status", "--checks"))
    assert "smoke" in human and "Check normal delivery" in human and "missing" in human.lower()


def compatibility(baseline, candidate, scratch, *, argument_diagnostics=False):
    repo, data, task = seed(baseline, scratch, [("smoke", "First check", "true")])
    for args in (("status",), ("status", "--json"), ("status", task, "--events", "--after", "2"),
                 ("status", task, "--events"), ("tasks", "--json")):
        before = cli(baseline, repo, data, *args)
        after = cli(candidate, repo, data, *args)
        assert (after.returncode, after.stdout, after.stderr) == (before.returncode, before.stdout, before.stderr), args
    for args in (("status", "--checks", "--events"), ("status", "--checks", "--after", "1")):
        result = cli(candidate, repo, data, *args)
        if argument_diagnostics and result.returncode != 2:
            raise SystemExit(
                f"Compatibility check failed for jiguang {shlex.join(args)}.\n"
                "Expected exit 2 because this argument combination is invalid.\n"
                f"Observed exit {result.returncode}.\n"
                f"stdout: {result.stdout.strip()[:480]}\n"
                f"stderr: {result.stderr.strip()[:480]}"
            )
        assert result.returncode == 2


def build(root, target):
    succeeded(run(["cargo", "build", "-q", "--offline", "--locked", "-p", "jiguang-cli",
                   "--target-dir", target], root, timeout=160))
    return target / "debug" / "jiguang"


def quality(root, target):
    for command in (["cargo", "fmt", "--all", "--", "--check"],
                    ["cargo", "clippy", "--offline", "--locked", "--workspace", "--all-targets",
                     "--target-dir", target, "--", "-D", "warnings"],
                    ["cargo", "test", "--offline", "--locked", "--workspace", "--target-dir", target]):
        result = run(command, root, timeout=175)
        assert result.returncode == 0, (
            f"{' '.join(command[:2])} exited with {result.returncode}.\n"
            f"stderr (last 1,400 characters):\n{result.stderr.rstrip()[-1400:]}\n"
            f"stdout (last 1,800 characters):\n{result.stdout.rstrip()[-1800:]}"
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("check", choices=("behavior", "compatibility", "quality"))
    parser.add_argument("baseline", type=Path)
    parser.add_argument("target", type=Path)
    parser.add_argument("--argument-diagnostics", action="store_true")
    args = parser.parse_args()
    root = Path.cwd()
    if args.check == "quality":
        quality(root, args.target)
    else:
        candidate = build(root, args.target)
        with tempfile.TemporaryDirectory(prefix="jiguang-check-view-") as tmp:
            if args.check == "compatibility":
                compatibility(args.baseline, candidate, Path(tmp),
                              argument_diagnostics=args.argument_diagnostics)
            else:
                behavior(args.baseline, candidate, Path(tmp))
    print(f"PASS {args.check}")
