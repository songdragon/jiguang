#!/usr/bin/env python3
"""Rebuild the two cold budget stops with the official serializers and local replies."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
source = TASKS / "JG-0154-review-finding-continuation/evidence/replay.py"
spec = spec_from_file_location("checkpoint", source)
checkpoint = module_from_spec(spec)
spec.loader.exec_module(checkpoint)
build = checkpoint.prior.build
root = checkpoint.prior.ROOT


def run(binary, directory, archive):
    task = archive.name.rsplit("-", 1)[1]
    checkpoint.prior.bench.prepare(task, directory)
    patch = archive / "candidate.diff"
    if patch.stat().st_size:
        subprocess.run(["git", "apply", patch], cwd=directory / "workspace", check=True)
    tape = directory / "seed.jsonl"
    events = (archive / "events.jsonl").read_text()
    events = (events.replace(f"/private/tmp/jg167-cold/{archive.name}", str(directory))
                    .replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(root))
                    .replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable))
    tape.write_text(events)
    checkpoint.install_cli_checkpoint(directory, tape)
    return json.loads(subprocess.check_output([binary, directory], text=True, timeout=80))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target", "archive"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    older = args.out / "original-source"
    older.mkdir()
    archive = args.out / "original-source.tar"
    with archive.open("wb") as output:
        subprocess.run(["git", "archive", "0da67de", "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=root, stdout=output, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(older, filter="data")
    fixture = HERE / "prepare_request.rs"
    old = build(older, args.out / "original-package", args.target, fixture)
    current = build(root, args.out / "current-package", args.target, fixture)
    results = {}
    for name in ("glm-events", "openai-search"):
        results[name] = {label: run(binary, args.out / f"{name}-{label}", args.archive / name)
                         for label, binary in (("before", old), ("after", current))}
    print(json.dumps(results, indent=2))
