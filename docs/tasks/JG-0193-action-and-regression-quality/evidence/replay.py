#!/usr/bin/env python3
"""Replay the archived Flash failure points without contacting a model provider."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
ROOT = TASKS.parents[1]
BASE = TASKS / "JG-0192-retain-evidence-through-budget-transitions/evidence"
spec = spec_from_file_location("archival_review", BASE / "replay_review.py")
review = module_from_spec(spec)
spec.loader.exec_module(review)


def build_fixture(out):
    fixture = out / "probe.rs"
    source = (review.CHECKPOINT / "prepare_request.rs").read_text()
    changes = (
        ('    run: Run,\n    workspace:', '    mut run: Run,\n    workspace:'),
        (
            '    assert_eq!(tools.snapshot(work).await.unwrap(), run.baseline);',
            '    let snapshot = tools.snapshot(work).await.unwrap();\n'
            '    if env::var_os("JIGUANG_PROBE_EXTERNAL_CHANGE").is_some() {\n'
            '        run.baseline = snapshot;\n'
            '    } else {\n'
            '        assert_eq!(snapshot, run.baseline);\n'
            '    }',
        ),
        (
            '        "has_verify_fixture": items.clone().any(|text| {',
            '        "has_same_task_paging": items.clone().any(|text| text.contains('
            '"Collect two distinct run_id values from run_started rows of that same task")),\n'
            '        "has_observed_fixture_dependencies": items.clone().any(|text| text.contains('
            '"std, tempfile and serde_json")),\n'
            '        "has_external_decision_guidance": wire.to_string().contains('
            '"Ask the user only for an external decision"),\n'
            '        "has_historical_source_notice": wire.to_string().contains('
            '"tool results predate the current workspace snapshot"),\n'
            '        "has_verify_fixture": items.clone().any(|text| {',
        ),
        (
            '            "model_error_messages": error_messages,',
            '            "model_error_messages": error_messages,\n'
            '            "report": report,\n'
            '            "executed_reads": rows.iter().filter_map(|row| match &row.event {\n'
            '                Event::ToolStarted { intent } if matches!(intent.call, '
            'jiguang_core::ports::ToolCall::ReadFile { .. }) => Some(&intent.call),\n'
            '                _ => None,\n'
            '            }).collect::<Vec<_>>(),',
        ),
        (
            '    match run.model.clone() {',
            '    if let Some(path) = env::var_os("JIGUANG_PROBE_RUN") {\n'
            '        run = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();\n'
            '    }\n'
            '    match run.model.clone() {',
        ),
        (
            '            usage: Some(Usage {\n'
            '                input_tokens: 1,\n'
            '                output_tokens: 1,\n'
            '            }),',
            '            usage: Some(env::var_os("JIGUANG_PROBE_USAGE").map_or(\n'
            '                Usage { input_tokens: 1, output_tokens: 1 },\n'
            '                |path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap(),\n'
            '            )),',
        ),
    )
    for old, new in changes:
        assert source.count(old) == 1
        source = source.replace(old, new)
    fixture.write_text(source)
    return fixture


def settle(rows, endpoint, workspace_snapshot):
    kept = [row for row in rows if row["seq"] <= endpoint]
    assert kept[-1]["seq"] == endpoint
    report = rows[-1]["report"].copy()
    report.update(
        outcome="budget_exhausted",
        message="Offline checkpoint before the next request.",
        steps=sum(row["kind"] == "model_started" for row in kept),
        tools=sum(row["kind"] == "tool_started" for row in kept),
        known_tokens=sum(sum(row["usage"].values()) for row in kept
                         if row["kind"] == "model_finished"),
        workspace_snapshot=workspace_snapshot,
    )
    return kept + [{**rows[-1], "seq": endpoint + 1, "report": report}]


def prepare_flash(out, task, external_change=False):
    archive = BASE / "candidate" / f"deepseek-{task}"
    review.replay.checkpoint.prior.bench.prepare(task, out)
    workspace = out / "workspace"
    old = Path((archive / "task.txt").read_text().splitlines()[0].split()[-1].removesuffix("."))
    tape = out / "seed.jsonl"
    raw = (archive / "events.jsonl").read_text().replace(str(old.parent), str(out))
    rows = list(map(json.loads, raw.splitlines()))
    if external_change:
        # Exercise the source boundary independently of private reasoning files.
        for row in rows:
            row.pop("assistant_replay", None)
            for entry in row.get("calls", []):
                entry.pop("replay", None)
            if "intent" in row:
                row["intent"].pop("replay", None)
    if task == "search":
        checkpoint = next(row["seq"] for row in rows if (row.get("error") or {}).get("kind") == "output_limit")
        snapshot = rows[1]["run"]["baseline"]
    else:
        subprocess.run(["git", "apply", archive / "candidate.diff"], cwd=workspace, check=True)
        creation = next(row["intent"]["call"] for row in rows if row.get("intent", {}).get("call", {}).get("tool") == "write_file")
        path = Path(creation["path"])
        assert path == Path("crates/jiguang-cli/tests/event_pages.rs")
        (workspace / path).write_text(creation["contents"])
        proof = next(row for row in rows if "unresolved import `assert_cmd`" in row.get("result", {}).get("output", ""))
        checkpoint = proof["seq"]
        snapshot = proof["result"]["verification_evidence"]["before"]
    staged = settle(rows, checkpoint, snapshot)
    tape.write_text("".join(json.dumps(row) + "\n" for row in staged))
    review.replay.checkpoint.install_cli_checkpoint(out, tape)
    return rows[1]["run"]["budget"], staged[-1]["report"]


def capture(binary, out, task, external_change=False):
    prepare_flash(out, task, external_change)
    env = os.environ.copy()
    if external_change:
        path = out / "workspace/crates/jiguang-platform/src/tools.rs"
        path.write_text("// changed between runs\n" + path.read_text())
        env["JIGUANG_PROBE_EXTERNAL_CHANGE"] = "1"
    return json.loads(subprocess.check_output([binary, out, "1"], text=True, timeout=120, env=env))


def replay_gpt_format(binary, out, actual):
    original = BASE / "candidate/openai-search"
    review.replay.checkpoint.prior.bench.prepare("search", out)
    subprocess.run(["git", "apply", original / "candidate.diff"], cwd=out / "workspace", check=True)
    old = Path((actual / "recorded-root.txt").read_text().strip())
    text = (actual / "events.jsonl").read_text().replace(str(old), str(out))
    events = list(map(json.loads, text.splitlines()))
    original_end = next(i for i, row in enumerate(events) if row["kind"] == "run_settled") + 1
    tape = out / "seed.jsonl"
    tape.write_text("".join(json.dumps(row) + "\n" for row in events[:original_end]))
    review.replay.checkpoint.install_cli_checkpoint(out, tape)
    attempt = events[original_end:]
    run = attempt[0]["run"]
    assert run["budget"]["tokens"] == 5846 and run["budget"]["tools"] == 8
    run["budget"]["steps"] = 1
    edits = [row["intent"]["call"] for row in attempt
             if row.get("intent", {}).get("call", {}).get("tool") == "edit_file"]
    edit, = edits
    receipt, = (row["usage"] for row in attempt if row["kind"] == "model_finished")
    env = os.environ.copy()
    for key, data in (("JIGUANG_PROBE_RUN", run), ("JIGUANG_REPLAY_EDIT", edit),
                      ("JIGUANG_PROBE_USAGE", receipt)):
        path = out / f"{key.lower()}.json"
        path.write_text(json.dumps(data) + "\n")
        env[key] = str(path)
    result = json.loads(subprocess.check_output([binary, out, "1"], text=True, timeout=150, env=env))
    grader = review.replay.checkpoint.prior.BENCH / "grade.py"
    subprocess.run([sys.executable, "-I", grader, "judge", "--case", out],
                   stdout=subprocess.DEVNULL, check=False)
    result["independent_grade"] = json.loads((out / "grade.json").read_text())
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("out", "target", "sources"):
        parser.add_argument(f"--{key}", type=lambda value: Path(value).resolve(),
                            required=key != "sources")
    parser.add_argument("--gpt-format", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    args.out.mkdir()
    binary = review.replay.build(args.sources or ROOT, args.out / "harness", args.target,
                                 build_fixture(args.out))
    results = {
        "search-output-limit": capture(binary, args.out / "search", "search"),
        "search-external-change": capture(binary, args.out / "changed", "search", external_change=True),
        "paging-first-missing-dependency": capture(binary, args.out / "events", "events"),
    }
    if args.gpt_format:
        results["gpt-format"] = replay_gpt_format(binary, args.out / "gpt-format", args.gpt_format)
    (args.out / "replay.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
