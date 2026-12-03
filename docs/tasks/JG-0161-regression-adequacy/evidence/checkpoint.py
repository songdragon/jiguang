#!/usr/bin/env python3
"""Rebuild the exact Flash or GLM search candidate and its frozen ledger."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
EVIDENCE = Path(__file__).resolve().parent
TASKS = EVIDENCE.parents[1]
ROOT = TASKS.parents[1]


def load(name, path):
    spec = spec_from_file_location(name, path)
    module = module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


base = load("benchmark_checkpoint", TASKS / "JG-0154-review-finding-continuation/evidence/replay.py")
official = TASKS / "JG-0152-action-and-fixture-evidence/evidence/official"
fixture = TASKS / "JG-0160-rebuild-generated-fixtures/evidence"
glm = TASKS / "JG-0159-baseline-regression-delivery/evidence"
SOURCES = {
    "flash": (
        official / "deepseek-search",
        TASKS / "JG-0156-flash-repair-output/evidence",
        TASKS / "JG-0157-compiler-opening-anchor/evidence",
        fixture / "first",
        fixture / "coverage",
    ),
    "glm": (
        official / "glm-search",
        TASKS / "JG-0154-review-finding-continuation/evidence/support-official/glm",
        TASKS / "JG-0158-behavior-before-regression/evidence",
        glm / "with-contract",
        glm / "after-compiler-repair",
    ),
}
OLD_ROOTS = {
    "flash": ("/private/tmp/jg152/official/deepseek-search", "/private/tmp/jg159/flash",
              "/private/tmp/jg160/flash", "/private/tmp/jg161/flash"),
    "glm": ("/private/tmp/jg152/official/glm-search", "/private/tmp/jg158/glm",
            "/private/tmp/jg160/glm", "/private/tmp/jg160/glm-versioned",
            "/private/tmp/jg160/glm-replay-complete/recorded", "/private/tmp/jg161/glm-contract"),
}


def prepare(model, directory, target=None):
    base.prior.bench.prepare("search", directory)
    if target is not None:
        (directory / "target").symlink_to(target.resolve(), target_is_directory=True)
    sources = SOURCES[model]
    patch = sources[-1] / "candidate.diff"
    grade = json.loads((sources[-1] / "grade.json").read_text())
    assert sha256(patch.read_bytes()).hexdigest() == grade["patch_sha256"]
    subprocess.run(["git", "apply", patch], cwd=directory / "workspace", check=True)
    tape = directory / "seed.jsonl"
    raw = "\n".join((source / "events.jsonl").read_text().rstrip() for source in sources)
    events = list(map(json.loads, raw.splitlines()))
    assert [row["seq"] for row in events] == list(range(1, 1 + events[-1]["seq"]))
    assert events[-1]["seq"] == {"flash": 156, "glm": 147}[model]
    for previous in OLD_ROOTS[model]:
        raw = re.sub(re.escape(previous) + r'(?=/|"|\\n)', lambda _: str(directory), raw)
    raw = (raw.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
              .replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable))
    tape.write_text(raw + "\n")
    base.install_cli_checkpoint(directory, tape)
    return events[-1]["task_id"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model", choices=tuple(SOURCES))
    parser.add_argument("directory", type=Path)
    parser.add_argument("--target", type=Path)
    options = parser.parse_args()
    print(prepare(options.model, options.directory.resolve(), options.target))
