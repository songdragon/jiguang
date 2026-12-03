#!/usr/bin/env python3
"""Rebuild the original Flash repair checkpoint without contacting a model."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
source = TASKS / "JG-0154-review-finding-continuation/evidence/replay.py"
spec = spec_from_file_location("continuation", source)
continuation = module_from_spec(spec)
spec.loader.exec_module(continuation)
ARCHIVE = TASKS / "JG-0152-action-and-fixture-evidence/evidence/official/deepseek-search"
OLD_ROOT = "/private/tmp/jg152/official/deepseek-search"
REPAIR = Path(__file__).resolve().parent


def prepare(directory, target=None, after_repair=False):
    continuation.prior.bench.prepare("search", directory)
    if target is not None:
        (directory / "target").symlink_to(target.resolve(), target_is_directory=True)
    patch = (REPAIR if after_repair else ARCHIVE) / "candidate.diff"
    subprocess.run(["git", "apply", patch], cwd=directory / "workspace", check=True)
    rows = (ARCHIVE / "events.jsonl").read_text()
    last = json.loads(rows.splitlines()[-1])
    assert last["seq"] == 54 and last["report"]["outcome"] == "budget_exhausted"
    if after_repair:
        continuation_rows = (REPAIR / "events.jsonl").read_text()
        extended = [json.loads(row) for row in continuation_rows.splitlines()]
        assert extended[0]["seq"] == last["seq"] + 1
        assert extended[-1]["report"]["workspace_snapshot"] != last["report"]["workspace_snapshot"]
        rows = rows.rstrip() + "\n" + continuation_rows.replace("/private/tmp/jg159/flash", str(directory))
    tape = directory / "seed.jsonl"
    tape.write_text(rows.replace(OLD_ROOT, str(directory))
                         .replace("/Users/songdragon/projects/dragon/agents/coding/jiguang",
                                  str(continuation.prior.ROOT))
                         .replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable))
    continuation.install_cli_checkpoint(directory, tape)
    return last["task_id"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--target", type=Path)
    parser.add_argument("--after-repair", action="store_true")
    args = parser.parse_args()
    print(prepare(args.directory.resolve(), args.target, args.after_repair))
