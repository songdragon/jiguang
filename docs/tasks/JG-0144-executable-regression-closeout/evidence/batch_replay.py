#!/usr/bin/env python3
"""Compare same-version focused replacements with rejected mixed proposals."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path

previous = Path(__file__).resolve().parents[2] / "JG-0143-scoped-verification-read/evidence/replay.py"
spec = spec_from_file_location("scoped_read_replay", previous)
fixture = module_from_spec(spec)
spec.loader.exec_module(fixture)


def edit(call_id, old, new, path=None, version=95):
    return fixture.visible.call("edit_file", call_id, path=path or fixture.REGRESSION,
                                version_id=version, edits=[{"old": old, "new": new}])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "workspace", "checkpoint", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    first = edit("message", '.expect("run status");', '.expect("invoke status");')
    cases = {
        "before": (args.baseline, [first, edit("diagnostic", '.expect("decode status")', '.expect("parse status")')]),
        "after": (args.candidate, [first, edit("diagnostic", '.expect("decode status")', '.expect("parse status")')]),
        "other_file": (args.candidate, [first, edit("different-file", "old", "new", path=fixture.EXAMPLE)]),
        "other_version": (args.candidate, [first, edit("stale", '.expect("decode status")', '.expect("parse status")', version=94)]),
        "overlap": (args.candidate, [first, edit("overlap", '"run status"', '"fetch status"')]),
    }
    results = {}
    for label, (binary, calls) in cases.items():
        _, events, patch = fixture.run(binary, args.workspace, args.checkpoint, args.out / label,
                                       [calls], 1, 42000)
        errors = [event["error"]["message"] for event in events if event["kind"] == "model_finished" and event["error"]]
        finished = [event["result"] for event in events if event["kind"] == "tool_finished"]
        writes = [event["intent"]["call"] for event in events if event["kind"] == "tool_started"
                  and event["intent"]["call"]["tool"] == "edit_file"]
        results[label] = {"errors": errors, "writes": len(writes), "patch_sha256": patch,
                          "replacement_count": sum(len(call["edits"]) for call in writes),
                          "tool_failures": [result["output"][:192] for result in finished if result["status"] == "error"]}
    parent = sha256((args.checkpoint / "judge/candidate.diff").read_bytes()).hexdigest()
    for label in ("before", "other_file", "other_version", "overlap"):
        assert results[label]["patch_sha256"] == parent, results[label]
    assert results["before"]["errors"] and not results["after"]["errors"], results
    assert results["after"]["replacement_count"] == 2 and results["after"]["writes"] == 1, results
    assert results["after"]["patch_sha256"] != parent, results
    assert "overlap" in " ".join(results["overlap"]["tool_failures"]).lower(), results["overlap"]
    print(json.dumps({"candidate_sha256": sha256(args.candidate.read_bytes()).hexdigest(), "cases": results}, indent=2))


if __name__ == "__main__":
    main()
