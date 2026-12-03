#!/usr/bin/env python3
"""Replay the CLI edit transition and run the Fake fixture printed in the model request."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess

source = Path(__file__).resolve().parents[2] / "JG-0151-declaration-and-regression/evidence/replay.py"
spec = spec_from_file_location("declaration_replay", source)
prior = module_from_spec(spec)
spec.loader.exec_module(prior)
ROOT = Path(__file__).resolve().parents[4]


def fixture_from_request(request):
    for message in request["messages"]:
        for block in message["content"]:
            text = block.get("text", "")
            if text.startswith("{") and '"example_from_earlier_read"' in text:
                contract = json.loads(text)["example_from_earlier_read"]["contract"]
                return json.loads(contract.split("\n", 1)[1])
    raise ValueError("The request did not present an executable fixture.")


def run_fixture(binary, work, fixture):
    work.mkdir()
    workspace = work / "workspace"
    workspace.mkdir()
    subprocess.run(["git", "init", "--quiet"], cwd=workspace, check=True)
    (workspace / fixture["fixture_file"]).write_text(fixture["fixture_contents"])
    (workspace / fixture["script_file"]).write_text(json.dumps(fixture["script"]))
    runner = [binary, "--workspace", workspace, "--data-dir", work / "state"]
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    output = subprocess.run([*runner, *fixture["run_args"]], cwd=workspace, env=env,
                            capture_output=True, text=True, timeout=20)
    assert output.returncode == 0, output.stdout + output.stderr
    events = [json.loads(line) for line in subprocess.check_output(
        [*runner, *fixture["output_args"]], cwd=workspace, env=env, text=True).splitlines()]
    search = next(row for row in events if row["kind"] == "tool_started" and row["intent"]["call"]["tool"] == "search")
    settled = next(row for row in events if row["kind"] == "tool_finished"
                   and row["execution_id"] == search["intent"]["execution_id"])
    report = events[-1]["report"]
    assert report["outcome"] == "completed" and report["known_tokens"] == 0
    assert settled["result"]["status"] == "ok" and "sample.txt:1:the needle is here" in settled["result"]["output"]
    return dict(outcome=report["outcome"], tool_output=settled["result"]["output"], model_tokens=report["known_tokens"],
                execution_id_join=True, verify_passed=bool(report["verified_checks"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "archive", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--cached", type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    archive = args.archive
    runs = {}
    for case, paths in (("openai-events", ()), ("deepseek-search", (prior.SEARCH_IMPL,))):
        replies = prior.first_write.recorded_replies(archive / case / "events.jsonl", 1 if not paths else 2)
        if case == "openai-events":
            replies.append(([prior.first_write.call("search", "storage-declaration", query="fn read(", path=prior.STORAGE)],
                            {"input_tokens": 2847, "output_tokens": 113}))
        runs[case] = {label: prior.capture(binary, case, args, label, replies, paths)
                      for label, binary in (("baseline", args.baseline), ("candidate", args.candidate))}
    old, new = (run["requests"][-1] for run in runs["openai-events"].values())
    assert old["observed_store_read_declaration"] and "read_file" in old["tools"]
    assert new["observed_store_read_declaration"] and set(new["tools"]) == {"edit_file", "request_input"}
    path = args.out / "deepseek-search/candidate/request-3.json"
    fixture = fixture_from_request(json.loads(path.read_text()))
    assert fixture == json.loads((ROOT / "crates/jiguang-core/src/context/fake_cli_fixture.json").read_text())
    runs["executable_fixture"] = run_fixture(args.candidate, args.out / "fixture-run", fixture)
    print(json.dumps(runs, indent=2), flush=True)


if __name__ == "__main__":
    main()
