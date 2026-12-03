#!/usr/bin/env python3
"""Replay the two cold checkpoints with official encoders and local responses."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
source = TASKS / "JG-0168-cold-budget-calibration/evidence/replay.py"
spec = spec_from_file_location("budget_replay", source)
prior = module_from_spec(spec)
spec.loader.exec_module(prior)
COLD = TASKS / "JG-0167-current-cold-matrix/evidence"
IMPLEMENTATION = "crates/jiguang-platform/src/tools.rs"


def seed_checkpoint(out, name):
    prior.checkpoint.prior.bench.prepare(name.rsplit("-", 1)[1], out)
    transcript = (COLD / name / "events.jsonl").read_text()
    transcript = (transcript.replace(f"/private/tmp/jg167-cold/{name}", str(out))
                           .replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(prior.root))
                           .replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable))
    rows = list(map(json.loads, transcript.splitlines()))
    if name == "deepseek-events":
        # Replay the public tool observations without private assistant blocks.
        for row in rows:
            if row["kind"] == "tool_batch_accepted":
                row.pop("assistant_replay", None)
                for call in row["calls"]:
                    call.pop("replay", None)
            if row["kind"] == "tool_started":
                row["intent"].pop("replay", None)
    seed = out / "seed.jsonl"
    seed.write_text("\n".join(map(json.dumps, rows)) + "\n")
    prior.checkpoint.install_cli_checkpoint(out, seed)


def observe(binary, out, name):
    seed_checkpoint(out, name)
    result = json.loads(subprocess.check_output([binary, out, "1"], text=True, timeout=80))
    assert not subprocess.check_output(["git", "status", "--porcelain"], cwd=out / "workspace"), out
    return result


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
        subprocess.run(["git", "archive", "038e5f3", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=prior.root, stdout=file, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(older, filter="data")
    fixture = source.with_name("prepare_request.rs")
    before = prior.build(older, args.out / "previous-package", args.target, fixture)
    after = prior.build(prior.root, args.out / "current-package", args.target, fixture)
    runs = {name: {label: observe(binary, args.out / f"{name}-{label}", name)
                   for label, binary in (("before", before), ("after", after))}
            for name in ("openai-search", "deepseek-events")}
    print(json.dumps(runs, indent=2), flush=True)
    search = runs["openai-search"]["after"]["wire_facts"]
    assert search["implementation_path"] == IMPLEMENTATION, search
    assert search["has_current_failure"] and search["has_project_instructions"], search
    assert search["tools"] == [{"name": "request_input", "paths": None},
                               {"name": "edit_file", "paths": [IMPLEMENTATION]}], search
    caller, = search["source"]
    assert caller["version_id"] > 0 and caller["shows_caller"] and caller["shows_definition"], caller
    cli = runs["deepseek-events"]["after"]["wire_facts"]
    assert cli["cli_ready"] and cli["has_current_failure"] and cli["has_project_instructions"], cli
    edit = next(tool for tool in cli["tools"] if tool["name"] == "edit_file")
    assert all(not path.startswith("/") and ".." not in Path(path).parts for path in edit["paths"]), edit
    assert "read_file" not in {tool["name"] for tool in cli["tools"]}, cli


if __name__ == "__main__":
    main()
