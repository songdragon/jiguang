"""Model-visible behavior, compile, formatting and quality checks for the two frozen tasks."""

import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0040-long-self-development-evaluation" / "evidence"))
from public_status import cli, run, succeeded


def command(argv, repo):
    result = run(argv, repo, timeout=240)
    print(result.stdout, end="", flush=True)
    print(result.stderr, end="", file=sys.stderr, flush=True)
    if result.returncode:
        raise subprocess.CalledProcessError(result.returncode, argv)
    return result.stdout


def cargo_args(case):
    return ["--locked", "--offline", "--target-dir", case / "target"]


def binary(case):
    command(["cargo", "build", "-p", "jiguang-cli", *cargo_args(case)], case / "workspace")
    return case / "target" / "debug" / "jiguang"


def turn(tool, **arguments):
    return {"action": "tool", "call": {"tool": tool, **arguments}}


class WorkspaceFixture:
    def __init__(self, built, base):
        self.binary = built
        self.repo = base / "repo"
        self.repo.mkdir()
        self.state = base / "state"
        self.script = base / "fake.json"
        succeeded(run(["git", "init", "--quiet", "--template="], self.repo))

    def result(self, *args):
        return cli(self.binary, self.repo, self.state, *args)

    def refresh_script(self, actions):
        self.script.write_text(json.dumps([
            *actions, turn("verify", criterion_id="check-1"),
            {"action": "finish", "message": "Fixture complete"},
        ]))

    def start(self, goal, *actions):
        self.refresh_script(actions)
        succeeded(self.result("run", goal, "--verify", '["true"]', "--fake-script", self.script))
        return json.loads(succeeded(self.result("status", "--json")))["task"]["id"]

    def resume(self, task):
        self.refresh_script([])
        succeeded(self.result("resume", task, "--fake-script", self.script))

    def events(self, task=None, *options):
        args = ["status", task] if task is not None else ["status"]
        return [json.loads(line) for line in succeeded(
            self.result(*args, "--events", *options)
        ).splitlines()]

    def search(self, query, scope=None):
        task = self.start("Inspect search result", turn("search", query=query, path=scope))
        results = [row["result"] for row in self.events(task) if row["kind"] == "tool_finished"]
        assert results[0]["status"] == "ok", results[0]
        return results[0]["output"]


def first_runs(fixture):
    task = fixture.start("Run one")
    (fixture.repo / "drift.txt").write_text("Invalidate prior verification.\n")
    fixture.resume(task)
    events = fixture.events(task)
    first, second = [event["run_id"] for event in events if event["kind"] == "run_started"]
    return task, first, second


def events_public(fixture):
    task, first, _ = first_runs(fixture)
    original = fixture.events(task)
    expected = [row for row in original if row.get("run_id") == first]
    assert len(expected) > 2
    assert fixture.events(task, "--run-id", first, "--limit", "2") == expected[:2]
    page = fixture.events(task, "--run-id", first, "--after", str(expected[1]["seq"]))
    assert page == expected[2:]


def search_public(fixture):
    query = "typed_symbol"
    (fixture.repo / "normal.txt").write_text(f"before {query} after\n")
    long = "x" * 680 + query + "z" * 670
    (fixture.repo / "long.txt").write_text(long + "\n")
    heading, *rows = fixture.search(query).splitlines()
    late = next((row for row in rows if row.startswith("long.txt:1:")), "")
    short = next((row for row in rows if row.startswith("normal.txt:1:")), "")
    assert heading.startswith("Matches: 2."), heading
    assert short == f"normal.txt:1:before {query} after", short
    prefix = "long.txt:1:"
    assert late.startswith(prefix), late
    preview = late[len(prefix):]
    assert query in preview, "matching literal was omitted from the long-line preview"
    assert preview.startswith("…") and preview.endswith("…"), preview
    assert len(preview.encode()) <= 512 and preview[1:-1] in long, preview
    assert len(rows) == 2, rows


PUBLIC = {"events": events_public, "search": search_public}


def check(name, case, subject):
    repo = case / "workspace"
    if name == "behavior":
        built = binary(case)
        with TemporaryDirectory(prefix="public-", dir=case) as base:
            PUBLIC[subject](WorkspaceFixture(built, Path(base)))
        print(f"Public {subject} behavior passed.")
    elif name == "compile":
        command(["cargo", "check", "--workspace", "--all-targets", *cargo_args(case)], repo)
    elif name == "format":
        command(["cargo", "fmt", "--all", "--", "--check"], repo)
    else:
        common = ["--workspace", *cargo_args(case)]
        command(["cargo", "clippy", *common, "--all-targets", "--", "-D", "warnings"], repo)
        command(["cargo", "test", *common], repo)


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("check", choices=("behavior", "compile", "format", "quality"))
    parser.add_argument("--case", type=Path, required=True)
    args = parser.parse_args()
    case = args.case.resolve()
    subject = json.loads((case / "case.json").read_text())["task"]
    try:
        check(args.check, case, subject)
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
