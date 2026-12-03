#!/usr/bin/env python3
"""Rebuild the two partial candidate worktrees and exercise their next requests."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PREVIOUS = TASKS / "JG-0170-edit-ready-and-repair-reservations/evidence"
source = PREVIOUS / "replay.py"
spec = spec_from_file_location("earlier_replay", source)
earlier = module_from_spec(spec)
spec.loader.exec_module(earlier)
previous = earlier.prior
builder = previous.prior
ROOT = builder.root


def seed(out, name):
    gpt = name == "gpt-search"
    builder.checkpoint.prior.bench.prepare("search" if gpt else "events", out)
    case = PREVIOUS / ("gpt-test-complete-file" if gpt else "flash-dependency")
    subprocess.run(["git", "apply", case / "candidate.diff"], cwd=out / "workspace", check=True)
    cold_key = "openai-search" if gpt else "deepseek-events"
    cold = (previous.COLD / cold_key / "events.jsonl").read_text()
    rows = [cold]
    old_paths = [f"/private/tmp/jg167-cold/{cold_key}"]
    if gpt:
        rows.append((earlier.source.parent / "gpt-search-warm/events.jsonl").read_text())
        old_paths.extend(["/private/tmp/jg169/live-gpt", "/private/tmp/jg170/cleanup-gpt"])
    else:
        old_paths.append("/private/tmp/jg170/dependency-flash")
    rows.append((case / "events.jsonl").read_text())
    events = "".join(rows)
    for path in old_paths:
        events = events.replace(path, str(out))
    events = events.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    events = events.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    records = list(map(json.loads, events.splitlines()))
    if not gpt:
        for row in records:
            if row["kind"] == "tool_batch_accepted":
                row.pop("assistant_replay", None)
                for call in row["calls"]:
                    call.pop("replay", None)
            if row["kind"] == "tool_started":
                row["intent"].pop("replay", None)
    tape = out / "seed.jsonl"
    tape.write_text("".join(json.dumps(row) + "\n" for row in records))
    builder.checkpoint.install_cli_checkpoint(out, tape)


def observe(binary, out, name, *limits):
    seed(out, name)
    repo = out / "workspace"
    command = ["git", "status", "--porcelain"]
    before = subprocess.check_output(command, cwd=repo)
    report = json.loads(subprocess.check_output([binary, out, "1", *limits], text=True, timeout=90))
    assert before == subprocess.check_output(command, cwd=repo), out
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    older = args.out / "previous-source"
    older.mkdir()
    archive = args.out / "previous-source.tar"
    with archive.open("wb") as file:
        subprocess.run(["git", "archive", "5c1b799", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=file, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(older, filter="data")
    fixture = (TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs")
    binaries = {
        label: builder.build(tree, args.out / f"{label}-package", args.target, fixture)
        for label, tree in (("before", older), ("after", ROOT))
    }
    runs = {name: {label: observe(binary, args.out / f"{name}-{label}", name)
                   for label, binary in binaries.items()}
            for name in ("gpt-search", "flash-paging")}
    runs["gpt-search-bounded"] = {
        label: observe(binary, args.out / f"gpt-search-bounded-{label}", "gpt-search", "3600", "10")
        for label, binary in binaries.items()
    }
    print(json.dumps(runs, indent=2), flush=True)
    assert runs["flash-paging"]["before"]["fixture_request_bytes"] is None
    flash = runs["flash-paging"]["after"]
    assert flash["wire_facts"]["has_wiring_anchors"] and flash["wire_facts"]["thinking"] == "disabled"
    edit, = flash["wire_facts"]["tools"]
    assert edit["name"] == "edit_file" and edit["paths"] == [
        "crates/jiguang-cli/src/commands.rs",
        "crates/jiguang-cli/src/inspection.rs",
        "crates/jiguang-cli/src/main.rs",
    ], edit
    assert flash["reservation"]["input"]["tokens"] + flash["reservation"]["output_tokens"] <= 2934
    gpt = runs["gpt-search-bounded"]
    assert gpt["before"]["fixture_request_bytes"] is None
    assert gpt["after"]["wire_facts"]["has_tool_description_anchor"]
    assert gpt["after"]["reservation"]["input"]["tokens"] + gpt["after"]["reservation"]["output_tokens"] <= 3600


if __name__ == "__main__":
    main()
