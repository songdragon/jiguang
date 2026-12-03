#!/usr/bin/env python3
"""Exercise bounded verification reads against an unchanged official checkpoint."""

import argparse
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
prior = Path(__file__).resolve().parents[2] / "JG-0142-verify-visible-edits/evidence/replay.py"
spec = spec_from_file_location("visible_edit_replay", prior)
visible = module_from_spec(spec)
spec.loader.exec_module(visible)

IMPLEMENTATION = "crates/jiguang-platform/src/tools.rs"
EXAMPLE = "crates/jiguang-cli/tests/completion_contract.rs"
REGRESSION = "crates/jiguang-cli/tests/search_preview.rs"


def read(path, call_id="read", start=42, end=89):
    return visible.call("read_file", call_id, path=path, start_line=start, end_line=end)


def edit(path, call_id="edit"):
    return visible.call("edit_file", call_id, path=path, version_id=84,
                        edits=[{"old": "    let _ = Fixture::new();\n",
                                "new": "    let _fixture = Fixture::new();\n"}])


def run(binary, work, checkpoint, destination, turns, max_steps, tokens):
    destination.mkdir()
    with visible.replay_workspace(work, checkpoint, destination / "workspace"):
        shutil.copytree(checkpoint / "state", destination / "state")
        env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
        env["JG143_REPLAY_KEY"] = "loopback"
        cli = [binary, "--workspace", work, "--data-dir", destination / "state"]
        with visible.ProtocolFixture() as fixture:
            fixture.outputs = turns.copy()
            with (destination / "run.log").open("x") as log:
                subprocess.run(
                    [*cli, "resume", "--provider", "deepseek", "--protocol", "messages",
                     "--model", "deepseek-flash", "--profile", "deepseek-flash-messages-v19",
                     "--thinking", "enabled", "--endpoint", fixture.endpoint("messages"),
                     "--api-key-env", "JG143_REPLAY_KEY", "--max-runs", "1", "--max-steps", str(max_steps),
                     "--max-tokens", str(tokens), "--max-tools", "30", "--max-input-bytes", "32000",
                     "--max-output-tokens", "4500", "--request-timeout", "10"],
                    env=env, cwd=work, stdout=log, stderr=subprocess.STDOUT, timeout=100,
                )
            assert not fixture.outputs, (destination / "run.log").read_text()
            requests = fixture.requests.copy()
        events = [json.loads(line) for line in subprocess.check_output(
            [*cli, "status", "--events"], env=env, cwd=work).splitlines()]
        run_events = [e for e in events if e["run_id"] == events[-1]["run_id"]]
        patch_sha = sha256(visible.migration.paths_and_patch(work)[1].encode()).hexdigest()
    return requests, run_events, patch_sha


def requests_summary(requests, events):
    projected = []
    reservations = [event["token_reservation"] for event in events if event["kind"] == "model_started"]
    for (request, size), reservation in zip(requests, reservations, strict=True):
        prompt = visible.preflight_replay.body_text(request)
        rows = [json.loads(line) for line in prompt.splitlines() if line.startswith("{")]
        facts = next((row for row in rows if "failed_registered_checks" in row), {})
        sources = next((row["source_view"] for row in rows if "source_view" in row), [])
        tools = {tool["name"]: tool for tool in request.get("tools", [])}
        read_scope = tools.get("read_file", {}).get("input_schema", {}).get("properties", {}).get("path", {})
        projected.append({"bytes": size, "tools": list(tools), "token_reservation": reservation,
                          "read_paths": read_scope.get("enum", []),
                          "suggested_reads": facts.get("suggested_support_reads", []),
                          "editable_paths": [source["path"] for source in sources],
                          "implementation_visible": any("fn preview_search_match" in source["source"]
                                                        for source in sources),
                          "fake_argv_visible": '--fake-script' in facts.get("untrusted_read_only_test_reference", {}).get("source", "")})
    return projected


def actions(events):
    return [event["intent"]["call"] for event in events if event["kind"] == "tool_started"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "preflight-baseline", "candidate", "actual-receipt", "workspace", "checkpoint", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    base = [args.workspace, args.checkpoint]
    stop = [visible.call("request_input", "stop", message="Finish the fixture capture.")]
    receipt = json.loads(args.actual_receipt.read_text())
    edits = [item["call"] for item in receipt["tools"] if item["call"]["tool"] == "edit_file"]
    assert len(edits) == 2, edits
    actual_batch = [visible.call(call["tool"], f"official-edit-{index}",
                                 **{k: v for k, v in call.items() if k != "tool"})
                    for index, call in enumerate(edits)]
    results = {}
    cases = {
        "baseline": (args.baseline, [stop], 2, 32000),
        "read-edit-verify": (args.candidate, [[read(IMPLEMENTATION, "implementation", 50, 97), read(EXAMPLE, "sibling")], [edit(REGRESSION)], stop], 3, 75000),
        "duplicate": (args.candidate, [[read(IMPLEMENTATION), read(IMPLEMENTATION, "duplicate")], stop], 2, 55000),
        "outside": (args.candidate, [[read("outside.rs")], stop], 2, 55000),
        "oversize": (args.candidate, [[read(IMPLEMENTATION, start=1, end=49)], stop], 2, 55000),
        "mixed": (args.candidate, [[read(IMPLEMENTATION), edit(REGRESSION)], stop], 2, 55000),
        "example-write": (args.candidate, [[read(EXAMPLE)], [edit(EXAMPLE)], stop], 3, 75000),
        "final-request": (args.candidate, [stop], 1, 32000),
        "tight-budget": (args.candidate, [stop], 2, 22000),
        "partial-edit-before": (args.preflight_baseline, [actual_batch], 1, 32000),
        "partial-edit-after": (args.candidate, [actual_batch], 1, 32000),
    }
    for name, (binary, output, steps, tokens) in cases.items():
        requests, events, patch_sha = run(binary, *base, args.out / name, output, steps, tokens)
        requests = requests_summary(requests, events)
        tools = actions(events)
        errors = [event["error"] for event in events if event["kind"] == "model_finished" and event["error"]]
        finished = [event["result"] for event in events if event["kind"] == "tool_finished"]
        checks = [result["verification_evidence"] for result in finished if result.get("verification_evidence")]
        results[name] = {"requests": requests, "tool_actions": [item["tool"] for item in tools],
                         "tool_statuses": [result["status"] for result in finished],
                         "verification": {check["criterion_id"]: check["exit_code"] for check in checks},
                         "patch_sha256": patch_sha, "errors": errors}
        if name in {"duplicate", "outside", "oversize", "mixed"}:
            assert not tools and errors[0]["kind"] == "invalid_output", (name, tools, errors)
        if name == "example-write":
            assert [tool["tool"] for tool in tools] == ["read_file"] and errors[0]["kind"] == "invalid_output", results[name]
    before = results["baseline"]["requests"][0]
    first, second, _ = results["read-edit-verify"]["requests"]
    assert before["read_paths"] == [], before
    assert set(first["read_paths"]) == {IMPLEMENTATION, EXAMPLE}, first
    assert second["implementation_visible"] and second["fake_argv_visible"], second
    assert EXAMPLE not in second["editable_paths"] and second["read_paths"] == [], second
    assert results["read-edit-verify"]["tool_actions"][:4] == ["read_file", "read_file", "edit_file", "verify"], results["read-edit-verify"]
    assert all("read_file" not in results[name]["requests"][0]["tools"] for name in ("tight-budget", "final-request")), results
    final = results["final-request"]
    assert final["tool_actions"] == ["read_file", "read_file"], final
    assert final["requests"][0]["implementation_visible"] and final["requests"][0]["fake_argv_visible"], final
    before, after = (results[name] for name in ("partial-edit-before", "partial-edit-after"))
    assert before["patch_sha256"] == after["patch_sha256"] == receipt["candidate_sha256"], (before, after)
    assert before["tool_statuses"] == after["tool_statuses"][:4] == ["ok", "ok", "ok", "error"], (before, after)
    assert not before["verification"] and "regression" in after["verification"], (before, after)
    print(json.dumps({"binary_sha256": sha256(args.candidate.read_bytes()).hexdigest(), "results": results}, indent=2))


if __name__ == "__main__":
    main()
