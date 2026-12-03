#!/usr/bin/env python3
"""Compare the next request from the same failed Flash repair without paid calls."""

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
        trial = args.out / name
        summary = preflight.capture(binary, args.workspace, args.checkpoint, trial, "deepseek-search")
        body = preflight.body_text(json.loads((trial / "request.json").read_text()))
        rows = [json.loads(line) for line in body.splitlines() if line.startswith("{")]
        summary["repair_progress"] = next((row["repair_progress"] for row in rows if "repair_progress" in row), None)
        summary["trace_failing_input"] = "Trace the concrete failing input" in body
        report[name] = dict(binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), **summary)
    print(json.dumps(report, indent=2, ensure_ascii=False), flush=True)
    before, after = report.values()
    assert before["repair_progress"] is None and not before["trace_failing_input"]
    repair = after["repair_progress"]
    assert repair["criterion_id"] == "preview-utf8" and repair["assertion_unchanged"]
    assert repair["before_edit"]["snapshot"] != repair["after_edit"]["snapshot"]
    assert repair["before_edit"]["diagnostic"] == repair["after_edit"]["diagnostic"]
    assert "516 UTF-8 bytes" in repair["after_edit"]["diagnostic"]
    assert "content_budget" in repair["untrusted_replacement_excerpt"]["old"]
    assert "marker_budget" in repair["untrusted_replacement_excerpt"]["new"]
    path = repair["untrusted_replacement_excerpt"]["path"]
    assert any(row["tool"] == "read_file" and row["path"] == path for row in after["pre_model_tools"])
    assert {19, 25, 35, 50, 62, 80} <= set(after["source"][path]["lines"])
    assert after["source"][path]["version_id"] > 121
    assert after["trace_failing_input"] and after["thinking"] == "disabled"


if __name__ == "__main__":
    main()
