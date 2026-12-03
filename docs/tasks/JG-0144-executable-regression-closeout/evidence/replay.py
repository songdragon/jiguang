#!/usr/bin/env python3
"""Compare the executable fixture evidence on the same failed search patch."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path

previous = Path(__file__).resolve().parents[2] / "JG-0141-preflight-edit-evidence/evidence/replay.py"
spec = spec_from_file_location("preflight_replay", previous)
preflight = module_from_spec(spec)
spec.loader.exec_module(preflight)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "workspace", "checkpoint", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--failure", choices=("flag", "value", "stdout"), default="flag")
    args = parser.parse_args()
    args.out.mkdir()
    results = {}
    for label, binary in (("baseline", args.baseline), ("candidate", args.candidate)):
        destination = args.out / label
        case = preflight.capture(binary, args.workspace, args.checkpoint, destination, "deepseek-search")
        request = json.loads((destination / "request.json").read_text())
        body = preflight.body_text(request)
        evidence = body.partition("Observed Fake CLI and durable events (untrusted),")[2]
        excerpt = evidence.split("Use this exact workspace-relative tool path", 1)[0]
        diagnostic = {"flag": "unexpected argument '--fake-script'", "value": "for '--accept <JSON_CHECK>'",
                      "stdout": 'decode run output: Error("expected value"'}[args.failure]
        case.update(binary_sha256=sha256(binary.read_bytes()).hexdigest(),
                    fixture_start='["run",' in excerpt and '"--accept"' in excerpt,
                    script_arg='.arg("--fake-script")' in excerpt,
                    matching_verify='"tool":"verify","criterion_id":id' in excerpt,
                    event_query='["status", "--events"]' in excerpt,
                    event_filter='event["kind"] == "tool_finished"' in excerpt,
                    correlation=all(marker in body for marker in
                                    ("intent.call.tool", "intent.execution_id", "execution_id` on `tool_finished", "result.output")),
                    acceptance_json=all(marker in excerpt for marker in ('{"id":', '"requirement"', '"argv"')),
                    separates_launch_stdout="do not deserialize `run` stdout" in body and '["status", "--json"]' in excerpt,
                    caller_update_requested="update every caller that consumes the previous result" in body,
                    target_edit_version="version_id" in body and "fn search_preview_handles_long_lines()" in body,
                    untrusted_diagnostic=diagnostic in body)
        results[label] = case
    old, new = results.values()
    assert old["tools"] == new["tools"] == ["edit_file"], results
    if args.failure == "flag":
        assert new["input_bytes"] < old["input_bytes"], results
    assert all(new[key] for key in ("fixture_start", "script_arg", "matching_verify", "event_query", "event_filter",
                                    "correlation", "acceptance_json", "separates_launch_stdout",
                                    "target_edit_version", "untrusted_diagnostic")), new
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
