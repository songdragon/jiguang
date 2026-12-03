#!/usr/bin/env python3
"""Capture the next request from the same saved search failure without calling a provider."""

import argparse
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path

source = Path(__file__).resolve().parents[2] / "JG-0141-preflight-edit-evidence/evidence/replay.py"
spec = spec_from_file_location("preflight", source)
preflight = module_from_spec(spec)
spec.loader.exec_module(preflight)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "workspace", "checkpoint", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    report = {}
    for name, binary in (("baseline", args.baseline), ("candidate", args.candidate)):
        captured = preflight.capture(binary, args.workspace, args.checkpoint, args.out / name, "deepseek-search")
        report[name] = dict(binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), **captured)
    print(json.dumps(report, indent=2), flush=True)
    path = "crates/jiguang-platform/src/tools.rs"
    old, new = (report[name]["source"][path] for name in ("baseline", "candidate"))
    assert old["lines"] == list(range(57, 71)), old
    assert {19, 23, 25, 35, 50, 62, 80, 513} <= set(new["lines"]), new
    assert old["version_id"] == new["version_id"]
    assert report["candidate"]["pre_model_tools"] == []
    assert set(report["candidate"]["tools"]) == {"edit_file", "request_input"}


if __name__ == "__main__":
    main()
