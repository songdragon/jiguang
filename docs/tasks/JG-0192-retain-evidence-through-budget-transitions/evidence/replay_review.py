#!/usr/bin/env python3
"""Capture the request at each JG-0191 review checkpoint with local replies."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
ROOT = TASKS.parents[1]
CHECKPOINT = TASKS / "JG-0168-cold-budget-calibration/evidence"
ARCHIVE = TASKS / "JG-0191-desktop-and-jiguang-review/evidence"
GPT_REPAIR = TASKS / "JG-0189-frozen-search-rerun/evidence/openai-search"
spec = spec_from_file_location("local_replay", CHECKPOINT / "replay.py")
replay = module_from_spec(spec)
spec.loader.exec_module(replay)


def settle_at(events, end):
    rows = [row for row in events if row["seq"] <= end]
    assert rows[-1]["seq"] == end and rows[-1]["kind"] == "tool_finished"
    report = events[-1]["report"].copy()
    report.update(
        outcome="budget_exhausted",
        message="Offline checkpoint before preparing the next request.",
        steps=sum(row["kind"] == "model_started" for row in rows),
        tools=sum(row["kind"] == "tool_started" for row in rows),
        known_tokens=sum(
            sum(row["usage"].values()) for row in rows if row["kind"] == "model_finished"
        ),
    )
    return rows + [{**events[-1], "seq": end + 1, "report": report}]


def capture(binary, directory, vendor, end, private_replay):
    archived = ARCHIVE / f"jiguang-{vendor}-events.jsonl"
    original = list(map(json.loads, archived.read_text().splitlines()))
    run = original[1]["run"]
    head = run["baseline"]["head"]
    directory.mkdir()
    workspace = directory / "workspace"
    subprocess.run(["git", "init", "-q", workspace], check=True)
    subprocess.run(["git", "-C", workspace, "fetch", "-q", "--depth=1", ROOT, head], check=True)
    subprocess.run(["git", "-C", workspace, "checkout", "-q", "--detach", head], check=True)

    rows = settle_at(original, end)
    tape = directory / "seed.jsonl"
    tape.write_text("".join(json.dumps(row) + "\n" for row in rows))
    replay.checkpoint.install_cli_checkpoint(directory, tape)
    if private_replay is not None:
        task_state = next((directory / "state").iterdir()) / rows[0]["task_id"]
        shutil.copytree(private_replay, task_state / "private-model-replay")

    output = subprocess.check_output([binary, directory, "1"], text=True, timeout=90)
    facts = json.loads(output)
    assert not subprocess.check_output(["git", "-C", workspace, "status", "--porcelain"])
    assert facts["remaining"] == run["budget"]["tokens"] - rows[-1]["report"]["known_tokens"]
    return facts


def capture_repair(binary, directory, steps):
    replay.checkpoint.prior.bench.prepare("search", directory)
    subprocess.run(["git", "apply", GPT_REPAIR / "candidate.diff"],
                   cwd=directory / "workspace", check=True)
    old_workspace = Path((GPT_REPAIR / "task.txt").read_text().splitlines()[0]
                         .split()[-1].removesuffix("."))
    events = (GPT_REPAIR / "events.jsonl").read_text().replace(str(old_workspace.parent),
                                                               str(directory))
    tape = directory / "seed.jsonl"
    tape.write_text(events)
    replay.checkpoint.install_cli_checkpoint(directory, tape)
    return json.loads(subprocess.check_output([binary, directory, str(steps)], text=True, timeout=90))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("out", "target", "sources", "flash-private-replay"):
        parser.add_argument(f"--{option}", type=lambda value: Path(value).resolve(),
                            required=option in ("out", "target"))
    args = parser.parse_args()
    args.out.mkdir()
    fixture = args.out / "capture.rs"
    template = (CHECKPOINT / "prepare_request.rs").read_text()
    marker = '        "has_verify_fixture": items.clone().any(|text| {'
    assert template.count(marker) == 1
    fixture.write_text(template.replace(
        marker,
        '        "has_missing_fake_acceptance_hint": items.clone().any(|text| '
        'text.contains("The observed Fake run lacks explicit acceptance")),\n' + marker,
    ))
    binary = replay.build(args.sources or ROOT, args.out / "harness", args.target,
                          fixture)
    cases = (
        ("openai-closeout", "openai", 29),
        ("flash-first-trim", "flash", 16),
        ("flash-terminal-budget", "flash", 30),
    )
    reports = {}
    for label, vendor, end in cases:
        private = args.flash_private_replay if vendor == "flash" else None
        reports[label] = capture(binary, args.out / label, vendor, end, private)
    for steps in (1, 2):
        label = f"openai-registered-repair-{steps}-requests"
        reports[label] = capture_repair(binary, args.out / label, steps)
    (args.out / "replay.json").write_text(json.dumps(reports, indent=2) + "\n")


if __name__ == "__main__":
    main()
