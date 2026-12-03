#!/usr/bin/env python3
"""Capture current compiler repairs and an ineffective Flash proposal through local Messages."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[4]
TASKS = ROOT / "docs/tasks"
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call, resume


def capture(binary, checkpoint, workspace, out, protocol, profile, *, test_rename=False):
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Capture the repair request.")]]

        def propose():
            request, _ = fixture.requests[0]
            content = body_text(request)
            version = int(re.search(r'"version_id":(\d+)', content).group(1))
            path = "crates/jiguang-platform/src/tools.rs"
            source = (workspace / path).read_text()
            [line] = [line for line in source.splitlines()
                      if "preview_search_match(line, query, SEARCH_PREVIEW_MAX_BYTES)" in line]
            fixture.outputs[0:0] = [
                [call("edit_file", "rename", path=path, version_id=version,
                      edits=[dict(old=line, new=line.replace("preview_search_match", "preview_match"))])],
                [call("edit_file", "whitespace", path=path, version_id=version,
                      edits=[dict(old=line, new=line + "\n")])],
            ]

        if test_rename:
            fixture.on_first = propose
        flags = ("--thinking", "enabled", "--max-output-tokens", "2048") if protocol == "messages" else ()
        events = resume(binary, checkpoint, workspace, out, protocol, fixture,
                        profile=profile, max_tokens=42000, extra_flags=flags)
    first, size = fixture.requests[0]
    body = body_text(first)
    run = events[-1]["run_id"]
    current = [row for row in events if row["run_id"] == run]
    calls = [row["intent"]["call"] for row in current if row["kind"] == "tool_started"]
    errors = [row["error"]["message"] for row in current
              if row["kind"] == "model_finished" and row["error"]]
    result = {
        "binary_sha256": sha256(binary.read_bytes()).hexdigest(),
        "wire_bytes": size,
        "tools": [spec["name"] for spec in first["tools"]],
        "runtime_calls": calls,
        "dispatch_visible": "200 |         Action::Status {" in body,
        "declaration_visible": "65 |     Status {" in body,
        "dispatcher_callee_visible": "pub(crate) async fn status(" in body,
        "pattern_failure_visible": "error[E0027]: pattern does not mention fields" in body,
        "unresolved_pair_visible": all(s in body for s in
                                       ("SEARCH_PREVIEW_MAX_BYTES", "preview_search_match")),
        "errors": errors,
        "patch_unchanged": True,
    }
    if test_rename:
        assert len(fixture.requests) == 3
        result["same_tools_after_retry"] = all(first["tools"] == request["tools"]
                                                for request, _ in fixture.requests[1:])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "checkpoints", "matrix", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    gpt = "openai-events"
    flash = "deepseek-search"
    report = {}
    for name, protocol, profile in ((gpt, "responses", "openai-responses-v9"),
                                   (flash, "messages", "deepseek-flash-messages-v19")):
        inputs = args.checkpoints / name, args.matrix / name / "workspace"
        before = capture(args.baseline, *inputs, args.out / f"{name}-baseline", protocol, profile)
        after = capture(args.candidate, *inputs, args.out / f"{name}-candidate", protocol, profile,
                        test_rename=(name == flash))
        report[name] = {"baseline": before, "candidate": after}
    gpt_result = report[gpt]["candidate"]
    assert gpt_result["pattern_failure_visible"] and gpt_result["dispatch_visible"]
    assert gpt_result["declaration_visible"] and "verify" not in gpt_result["tools"]
    assert gpt_result["dispatcher_callee_visible"], gpt_result
    assert [tool["tool"] for tool in gpt_result["runtime_calls"]] in (
        [], ["search", "read_file", "read_file"],
        ["search", "read_file", "read_file", "read_file"],
    ), gpt_result
    flash_result = report[flash]["candidate"]
    assert flash_result["unresolved_pair_visible"] and flash_result["same_tools_after_retry"]
    assert any("leaves a reported missing name" in error for error in flash_result["errors"])
    assert any("Whitespace and comments" in error for error in flash_result["errors"])
    assert not any(tool["tool"] == "edit_file" for tool in flash_result["runtime_calls"])
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
