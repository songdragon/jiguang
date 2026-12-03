#!/usr/bin/env python3
"""Replay the archived Flash first edit and GPT nested CLI regression repair."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
source = TASKS / "JG-0169-evidence-to-first-edit/evidence/replay.py"
spec = spec_from_file_location("first_edit", source)
prior = module_from_spec(spec)
spec.loader.exec_module(prior)


def seed_search(out):
    prior.prior.checkpoint.prior.bench.prepare("search", out)
    saved = source.parent / "gpt-search-warm"
    subprocess.run(["git", "apply", saved / "candidate.diff"], cwd=out / "workspace", check=True)
    cold = (prior.COLD / "openai-search/events.jsonl").read_text()
    warm = (saved / "events.jsonl").read_text()
    events = (cold + warm).replace("/private/tmp/jg167-cold/openai-search", str(out))
    events = events.replace("/private/tmp/jg169/live-gpt", str(out))
    events = events.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang",
                             str(prior.prior.root))
    events = events.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    seed = out / "seed.jsonl"
    seed.write_text(events)
    prior.prior.checkpoint.install_cli_checkpoint(out, seed)


def observe(binary, out, name):
    if name == "gpt-regression":
        seed_search(out)
    else:
        prior.seed_checkpoint(out, "deepseek-events")
    command = ["git", "status", "--porcelain"]
    snapshot = subprocess.check_output(command, cwd=out / "workspace")
    result = json.loads(subprocess.check_output([binary, out, "1"], text=True, timeout=90))
    assert subprocess.check_output(command, cwd=out / "workspace") == snapshot
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--dependency-patch", type=lambda value: Path(value).resolve(),
                        help="apply the archived paging patch and independently test the storage API")
    args = parser.parse_args()
    args.out.mkdir()
    if args.dependency_patch:
        case = args.out / "storage"
        prior.prior.checkpoint.prior.bench.prepare("events", case)
        workspace = case / "workspace"
        subprocess.run(["git", "apply", args.dependency_patch], cwd=workspace, check=True)
        binary = prior.prior.build(workspace, args.out / "probe-package", args.target,
                                  Path(__file__).with_name("dependency_probe.rs"))
        subprocess.run([binary, case / "page.sqlite"], check=True)
        return
    older = args.out / "previous-source"
    older.mkdir()
    archive = args.out / "previous-source.tar"
    with archive.open("wb") as file:
        subprocess.run(["git", "archive", "9250236", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=prior.prior.root, stdout=file, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(older, filter="data")
    fixture = prior.source.with_name("prepare_request.rs")
    before = prior.prior.build(older, args.out / "previous-package", args.target, fixture)
    after = prior.prior.build(prior.prior.root, args.out / "current-package", args.target, fixture)
    runs = {name: {label: observe(binary, args.out / f"{name}-{label}", name)
                   for label, binary in (("before", before), ("after", after))}
            for name in ("gpt-regression", "flash-paging")}
    print(json.dumps(runs, indent=2), flush=True)
    regression = runs["gpt-regression"]["after"]["wire_facts"]
    assert regression["has_verify_fixture"] and regression["has_unchanged_tool_docs"], regression
    assert regression["has_fixture_helpers"], regression
    assert [tool["name"] for tool in regression["tools"]] == ["edit_lines"], regression
    flash = runs["flash-paging"]["after"]["wire_facts"]
    assert flash["cli_ready"] and flash["thinking"] == "disabled", flash
    dependency, = flash["source"]
    assert dependency["shows_storage_boundary"] and dependency["shows_storage_declaration"], dependency
    assert dependency["version_id"] > 0, dependency
    assert [tool["paths"] for tool in flash["tools"] if tool["name"] == "edit_file"] == [
        [dependency["path"]]
    ], flash


if __name__ == "__main__":
    main()
