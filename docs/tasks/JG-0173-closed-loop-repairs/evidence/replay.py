#!/usr/bin/env python3
"""Replay the first request after archived Flash edits and tool errors."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PRIOR = TASKS / "JG-0172-preserve-first-edit-evidence/evidence"
spec = spec_from_file_location("first_edit", PRIOR / "replay.py")
first_edit = module_from_spec(spec)
spec.loader.exec_module(first_edit)

CASES = {
    "flash-search": "deepseek-search",
    "flash-events": "deepseek-events",
    "flash-events-required": "deepseek-events",
}


def prepare(out, name):
    first_edit.seed(out, CASES[name])
    source = PRIOR / "live" / name
    manifest = json.loads((PRIOR / "live/manifest.json").read_text())[name]
    patch = source / "candidate.diff"
    if patch.stat().st_size:
        subprocess.run(["git", "apply", patch], cwd=out / "workspace", check=True)
    seed = out / "seed.jsonl"
    earlier = seed.read_text()
    older = f"/private/tmp/jg172/live-{name}"
    continuation = (source / "events.jsonl").read_text().replace(older, str(out))
    tail = list(map(json.loads, continuation.splitlines()))
    # The recorded run exhausted its one-request slice. Give the new run one slot.
    tail[0]["run"]["budget"]["steps"] = tail[-1]["report"]["steps"] + 1
    assert tail[0]["kind"] == "run_started" and tail[-1]["kind"] == "run_settled"
    seed.write_text(earlier + "".join(json.dumps(row) + "\n" for row in tail))
    (out / "state").rename(out / "prefix-state")
    first_edit.builder.checkpoint.install_cli_checkpoint(out, seed)
    if name == "flash-search":
        stderr = Path(__file__).with_name("flash-search-compile.stderr").read_bytes()
        digest = sha256(stderr).hexdigest()
        proof, = (
            row["result"] for row in tail if row["kind"] == "tool_finished"
            and (row["result"].get("verification_evidence") or {}).get("criterion_id") == "compile"
        )
        assert any(item["id"] == digest and item["bytes"] == len(stderr) for item in proof["artifacts"])
        root = out / "state" / sha256(bytes(out / "workspace")).hexdigest()
        artifacts = root / tail[-1]["task_id"] / "artifacts"
        artifacts.mkdir(parents=True)
        (artifacts / digest).write_bytes(stderr)
    tokens = manifest["max_tokens"] - tail[-1]["report"]["known_tokens"]
    tools = manifest["max_tools"] - tail[-1]["report"]["tools"]
    return str(tokens), str(tools)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("out", "target"):
        parser.add_argument(f"--{key}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    old = args.out / "source"
    old.mkdir()
    archive = args.out / "base.tar"
    with archive.open("wb") as file:
        subprocess.run(["git", "archive", "79f19e6", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=first_edit.ROOT, stdout=file, check=True)
    with tarfile.open(archive) as source:
        source.extractall(old, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    results = {}
    for label, tree in (("before", old), ("after", first_edit.ROOT)):
        binary = first_edit.builder.build(tree, args.out / f"{label}-package", args.target, fixture)
        for name in CASES:
            directory = args.out / f"{label}-{name}"
            budget = prepare(directory, name)
            command = ["git", "diff", "--binary"]
            before = subprocess.check_output(command, cwd=directory / "workspace")
            result = subprocess.check_output([binary, directory, "1", *budget], text=True, timeout=140)
            assert before == subprocess.check_output(command, cwd=directory / "workspace")
            results.setdefault(name, {})[label] = json.loads(result)
        if label == "after":
            directory = args.out / "reject-archived-edit"
            budget = prepare(directory, "flash-search")
            receipt = Path(__file__).with_name("flash-search") / "events.jsonl"
            edit, = (
                row["intent"]["call"] for row in map(json.loads, receipt.read_text().splitlines())
                if row["kind"] == "tool_started" and row["intent"]["call"]["tool"] == "edit_file"
            )
            proposal = directory / "archived-edit.json"
            proposal.write_text(json.dumps(edit))
            before = subprocess.check_output(["git", "diff", "--binary"], cwd=directory / "workspace")
            result = subprocess.check_output(
                [binary, directory, "1", *budget], text=True, timeout=140,
                env={**os.environ, "JIGUANG_REPLAY_EDIT": str(proposal)},
            )
            assert before == subprocess.check_output(["git", "diff", "--binary"], cwd=directory / "workspace")
            results["rejected_archived_edit"] = json.loads(result)
    print(json.dumps(results, indent=2), flush=True)
    search = results["flash-search"]
    assert not search["before"]["wire_facts"]["has_shared_arity_repair"], search
    assert search["after"]["wire_facts"]["has_shared_arity_repair"], search
    assert search["after"]["wire_facts"]["has_changed_arity_caller"], search
    assert search["after"]["fixture_request_bytes"] < search["before"]["fixture_request_bytes"], search
    for result in results["flash-events-required"].values():
        assert result["wire_facts"]["has_edit_parameter_feedback"], result
    rejection = results["rejected_archived_edit"]
    assert any("leaves the observed changed caller intact" in message
               for message in rejection["model_error_messages"]), rejection


if __name__ == "__main__":
    main()
