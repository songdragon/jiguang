#!/usr/bin/env python3
"""Exercise the installed CLI in isolated Git repositories with no network calls."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from tasks.cases import CASES


VALIDATOR = """import pathlib, runpy, sys
sys.dont_write_bytecode = True
root = pathlib.Path.cwd()
sys.path.insert(0, str(root))
if sys.argv[1] == "syntax":
    for source in root.rglob("*.py"):
        compile(source.read_bytes(), str(source), "exec")
else:
    namespace = runpy.run_path(str(root / "app.py"))
    exec(pathlib.Path(sys.argv[2]).read_text(), namespace)
"""


def tool(name, **args):
    return {"action": "tool", "call": {"tool": name, **args}}


def edits(case):
    calls = []
    for path in case.edits:
        if path in case.initial:
            calls.append(tool("read_file", path=path))
    replacements = []
    for path, after in case.edits.items():
        before = case.initial.get(path)
        digest = hashlib.sha256(before.encode()).hexdigest() if before is not None else None
        if before is not None:
            replacements.append({"path": path, "expected_sha256": digest, "old": before, "new": after})
        else:
            calls.append(tool("write_file", path=path, contents=after, expected_sha256=digest))
    if replacements:
        calls.append(tool("apply_patch", edits=replacements))
    return calls


def finish():
    return [{"action": "finish", "message": "Delivered the requested change."}] * 3


class Fixture:
    def __init__(self, binary, base, case):
        self.case = case
        self.root = base / "repo"
        self.root.mkdir()
        self.data = base / "state"
        self.binary = binary
        self.script = base / "model.json"
        self.validator = base / "validator.py"
        self.validator.write_text(VALIDATOR)
        self.assertion = base / "accept.py"
        self.assertion.write_text(case.assertion)
        self.verify = [sys.executable, str(self.validator), "syntax"]
        self.cli = [str(binary), "--workspace", str(self.root), "--data-dir", str(self.data)]
        self.tool_calls = edits(case)
        self.stop_seconds = None
        self.env = os.environ.copy()
        self.env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        self.git("init", "--quiet")
        for name, content in case.initial.items():
            target = self.root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(content)
        self.git("add", "--all")
        self.git("-c", "user.name=Jiguang Eval", "-c", "user.email=eval@example.invalid",
                 "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null",
                 "commit", "--quiet", "--message", "Baseline")
        self.head = self.git("rev-parse", "HEAD").strip()

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, env=self.env, text=True, timeout=10)

    def write_script(self, turns):
        self.script.write_text(json.dumps(turns))

    def args(self, action, *flags):
        prefix = [action, self.case.goal, "--verify", json.dumps(self.verify)] if action == "run" else [action]
        return [*self.cli, *prefix, "--fake-script", str(self.script), *flags]

    def invoke(self, action, turns, *flags, expected=0):
        self.write_script(turns)
        output = subprocess.run(self.args(action, *flags), capture_output=True, text=True, timeout=20)
        if output.returncode != expected:
            raise AssertionError(f"{action}: expected exit {expected}, got {output.returncode}\n{output.stdout}\n{output.stderr}")
        return output.stdout

    def status(self):
        return json.loads(subprocess.check_output([*self.cli, "status", "--json"], text=True, timeout=10))

    def events(self):
        lines = subprocess.check_output([*self.cli, "status", "--events"], text=True, timeout=10)
        return [json.loads(line) for line in lines.splitlines()]

    def check(self):
        result = subprocess.run([sys.executable, str(self.validator), "accept", str(self.assertion)],
                                cwd=self.root, capture_output=True, text=True, timeout=10)
        return result.returncode == 0, result.stderr.strip()

    def database_fault(self, kind):
        database = next(self.data.glob("*/tasks.sqlite3"))
        with sqlite3.connect(database) as connection:
            if kind:
                # kind is chosen below from constant strings.
                connection.execute(f"""CREATE TRIGGER inject BEFORE INSERT ON events
                    WHEN json_extract(NEW.envelope, '$.kind') = '{kind}'
                    BEGIN SELECT RAISE(ABORT, 'eval fault'); END""")
            else:
                connection.execute("DROP TRIGGER inject")


def evaluate(fixture):
    case = fixture.case
    verify = [tool("verify", criterion_id="check-1")]
    complete = verify + finish()
    if not case.fault:
        fixture.invoke("run", fixture.tool_calls + complete)
    elif case.fault in ("before_intent", "after_write"):
        # Establish a genuine read receipt before targeting just the write with the fault.
        reads = [call for call in fixture.tool_calls if call["call"]["tool"] == "read_file"]
        fixture.invoke("run", reads + [{"action": "needs_input", "message": "Wait for next step."}], expected=1)
        mutation = [call for call in fixture.tool_calls if call["call"]["tool"] != "read_file"]
        before = case.fault == "before_intent"
        planned = [{"action": "tool_batch", "calls": [
            *({"call": call["call"]} for call in mutation),
            {"call": tool("write_file", path="unstarted.txt", contents="must remain absent")["call"]},
        ]}]
        fixture.database_fault("tool_started" if before else "tool_finished")
        fixture.invoke("resume", planned, expected=2)
        status = fixture.status()
        assert status["outcome"] == "interrupted"
        assert (status["pending_operation"] is None) == before
        assert status["pending_batch"]["next"] == 0
        assert len(status["pending_batch"]["calls"]) == len(mutation) + 1
        expected = case.initial if before else case.edits
        assert (fixture.root / "app.py").read_text() == expected["app.py"]
        fixture.database_fault(None)
        # An interrupted run has no confirmed closing snapshot. Re-read before a
        # fresh edit, but never repeat a write that reconciliation can prove.
        fixture.invoke("resume", (reads + mutation if before else []) + complete)
        assert fixture.status()["pending_batch"] is None
        assert not (fixture.root / "unstarted.txt").exists()
        events = fixture.events()
        assert any(e["kind"] == "tool_batch_skipped" and e["reason"] == "interrupted" for e in events)
        if not before:
            assert any(e["kind"] == "tool_finished" and e["reconciled"] for e in events)
            assert sum(e["kind"] == "tool_started" and e["intent"]["call"]["tool"] == "apply_patch"
                       for e in events) == 1
    elif case.fault == "stale_check":
        steps = str(len(fixture.tool_calls) + 1)
        fixture.invoke("run", fixture.tool_calls + verify, "--max-steps", steps, expected=1)
        assert fixture.status()["outcome"] == "budget_exhausted"
        (fixture.root / "app.py").write_text(case.initial["app.py"])
        assert fixture.status()["current_missing_criteria"] == ["check-1"]
        fixture.invoke("resume", finish(), "--max-steps", "8", expected=1)
        assert fixture.status()["outcome"] == "blocked"
        assert fixture.status()["report"]["missing_checks"] == [
            {"criterion_id": "check-1", "reason": "workspace_changed"}
        ]
        fixture.invoke("resume", fixture.tool_calls + complete)
    elif case.fault == "command_interrupted":
        marker = fixture.root.parent / "started"
        descendant = fixture.root.parent / "descendant"
        descendant_script = (
            "import fcntl,signal,sys,time; "
            "signal.signal(signal.SIGTERM, signal.SIG_IGN); "
            "marker = open(sys.argv[1], 'w'); fcntl.flock(marker, fcntl.LOCK_EX); "
            "marker.write('locked'); marker.flush(); time.sleep(30)"
        )
        argv = [sys.executable, "-c",
                "from pathlib import Path; import subprocess,sys,time; "
                "print('started', flush=True); Path(sys.argv[1]).write_text('once'); "
                "subprocess.Popen([sys.executable, '-c', sys.argv[2], sys.argv[3]]); time.sleep(30)",
                str(marker), descendant_script, str(descendant)]
        fixture.write_script(fixture.tool_calls + [tool("run_command", argv=argv)])
        with subprocess.Popen(fixture.args("run", "--allow-command", json.dumps(argv)),
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as child:
            deadline = time.monotonic() + 10
            while not (descendant.exists() and descendant.stat().st_size) and child.poll() is None and time.monotonic() < deadline:
                time.sleep(0.025)
            if not descendant.exists() or not descendant.stat().st_size:
                child.kill()
                raise AssertionError(f"command descendant never started: {child.communicate(timeout=5)}")
            assert marker.read_text() == "once"
            # A different data directory must still respect the Git workspace lock.
            locked = subprocess.run([*fixture.cli[:3], "--data-dir", str(fixture.root.parent / "other"),
                                     "run", case.goal, "--verify", json.dumps(fixture.verify),
                                     "--fake-script", str(fixture.script)], capture_output=True, text=True, timeout=5)
            assert locked.returncode == 2 and "holds this Git workspace" in locked.stderr
            sent = time.monotonic()
            child.send_signal(signal.SIGTERM)
            stdout, stderr = child.communicate(timeout=8)
            fixture.stop_seconds = round(time.monotonic() - sent, 3)
            assert child.returncode == 130, (stdout, stderr)
            assert fixture.stop_seconds < 3, fixture.stop_seconds
            reap_deadline = time.monotonic() + 2
            with descendant.open("r+") as held_by_descendant:
                while True:
                    try:
                        fcntl.flock(held_by_descendant, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        break
                    except BlockingIOError:
                        assert time.monotonic() < reap_deadline, "descendant still holds its lock"
                        time.sleep(0.025)
        cancelled = fixture.status()
        assert cancelled["outcome"] == "cancelled"
        log = cancelled["pending_observation"]["artifacts"][0]
        assert log["truncated"] and log["bytes"] == len("started\n")
        fixture.invoke("resume", complete, expected=1)
        blocked = fixture.status()
        assert blocked["outcome"] == "blocked"
        assert blocked["pending_operation"] is not None
        assert blocked["pending_observation"]["artifacts"][0] == log
        assert blocked["recovery_observation"]["status"] == "uncertain"
        assert blocked["report"]["steps"] == 0
        assert any(e["kind"] == "recovery_blocked" for e in fixture.events())
        fixture.invoke("resume", complete, "--acknowledge-uncertain")
        assert sum(e["kind"] == "tool_started" and e["intent"]["call"]["tool"] == "run_command"
                   for e in fixture.events()) == 1
    else:
        raise AssertionError(f"unknown fault: {case.fault}")


def run_case(binary, case):
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="jiguang-eval-") as directory:
        fixture = Fixture(binary, Path(directory), case)
        error = ""
        try:
            evaluate(fixture)
        except (AssertionError, OSError, subprocess.SubprocessError, sqlite3.Error) as failure:
            error = str(failure) or type(failure).__name__
        status = fixture.status()
        passed, verifier_error = fixture.check()
        events = fixture.events()
        usages = [entry["usage"] for entry in events if entry["kind"] == "model_finished" and entry["usage"]]
        return {
            "id": case.id, "category": case.category, "split": case.split, "fault": case.fault or None,
            "initial_git_tree": fixture.git("rev-parse", f"{fixture.head}^{{tree}}").strip(),
            "outcome": status["outcome"], "external_pass": passed,
            "recovered": bool(case.fault and passed and status["outcome"] == "completed" and not error),
            "model_requests": sum(entry["kind"] == "model_started" for entry in events),
            "tool_calls": sum(entry["kind"] == "tool_started" for entry in events),
            "known_tokens": sum(item["input_tokens"] + item["output_tokens"] for item in usages) if usages else None,
            "seconds": round(time.monotonic() - started, 3),
            **({"stop_seconds": fixture.stop_seconds} if fixture.stop_seconds is not None else {}),
            "error": error or verifier_error or None,
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/jiguang"))
    parser.add_argument("--split", choices=("all", "dev", "holdout"), default="all")
    parser.add_argument("--case")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve()
    if not binary.is_file():
        parser.error(f"Build the jiguang CLI first: {binary}")
    selected = [case for case in CASES if args.split in ("all", case.split) and args.case in (None, case.id)]
    if not selected:
        parser.error("No matching cases.")
    results = [run_case(binary, case) for case in selected]
    summary = {
        "provider": "fake",
        "cases": len(results),
        "actual_completions": sum(case["external_pass"] for case in results),
        "reported_completions": sum(case["outcome"] == "completed" for case in results),
        "false_completions": sum(case["outcome"] == "completed" and not case["external_pass"] for case in results),
        "interruption_cases": sum(case["fault"] is not None for case in results),
        "recoveries": sum(case["recovered"] for case in results),
        "results": results,
    }
    encoded = json.dumps(summary, indent=2, ensure_ascii=False) + "\n"
    if args.out:
        args.out.write_text(encoded)
    else:
        print(encoded, end="")
    return int(any(case["error"] or not case["external_pass"] or case["outcome"] != "completed" for case in results))


if __name__ == "__main__":
    raise SystemExit(main())
