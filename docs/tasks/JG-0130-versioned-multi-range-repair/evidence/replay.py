#!/usr/bin/env python3
"""Replay the rejected Flash edit without writing to the scored worktree."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, resume


TEST = Path("crates/jiguang-cli/tests/search_preview.rs")


def capture(args, reject_scope):
    binary = args.candidate if reject_scope else args.baseline
    out = args.out / ("candidate" if reject_scope else "baseline")
    source = (args.workspace / TEST).read_text()
    malformed = [(line, row) for line, row in enumerate(source.splitlines(), 1)
                 if '"tool":"search",' in row]
    assert len(malformed) == 2
    wrapper = '"arguments":' in malformed[0][1]
    field = "arguments" if wrapper else "scope"
    with ProtocolFixture() as server:
        stop = call("request_input", "stop", message="Freeze the comparison.")
        server.outputs = [[stop]]

        def reject_extra_field():
            wire, _ = server.requests[0]
            assert [tool["name"] for tool in wire["tools"]] == ["edit_line_ranges"]
            version, = wire["tools"][0]["input_schema"]["properties"]["version_id"]["enum"]
            edits = [{"start_line": line, "end_line": line,
                      "new": row.replace('"path":null', '"path":"."') if wrapper
                      else row.replace('"pattern"', '"query"')}
                     for line, row in malformed]
            server.outputs.insert(0, [call("edit_line_ranges", "bad", version_id=version, edits=edits)])

        if reject_scope:
            server.on_first = reject_extra_field
        events = resume(binary, args.checkpoint, args.workspace, out, "messages", server,
                        profile="deepseek-flash-messages-v19", max_tokens=35000,
                        extra_flags=("--max-output-tokens", "6000"))
    initial, size = server.requests[0]
    summary = {
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "bytes": size, "tools": [tool["name"] for tool in initial["tools"]],
        "reference_lines": [line for line, _ in malformed],
        "versioned_ranges_only": "edit_line_ranges" in body_text(initial),
        "checkpoint_patch_unchanged": True,
    }
    if reject_scope:
        run_id = events[-1]["run_id"]
        errors = [r["error"]["message"] for r in events
                  if r["run_id"] == run_id and r["kind"] == "model_finished" and r["error"]]
        assert errors == [f'Fake action search uses undeclared field "{field}". Allowed fields are query, path.'], errors
        assert not any(r["run_id"] == run_id and r["kind"] == "tool_started"
                       and r["intent"]["call"]["tool"] == "edit_file" for r in events)
        summary["unsupported_field_rejected_before_write"] = errors[0]
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "checkpoint", "workspace", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    baseline = capture(args, False)
    candidate = capture(args, True)
    assert baseline["tools"] == ["edit_file"] and candidate["tools"] == ["edit_line_ranges"]
    assert candidate["bytes"] < baseline["bytes"], (baseline, candidate)
    print(json.dumps({"baseline": baseline, "candidate": candidate}, indent=2))


if __name__ == "__main__":
    main()
