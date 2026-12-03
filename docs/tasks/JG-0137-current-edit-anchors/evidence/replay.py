#!/usr/bin/env python3
"""Exercise deferred regression paths and separate versioned module anchors on real checkpoints."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0135-scoped-paths-and-bindings/evidence"))
from repair_replay import ProtocolFixture, body_text, call, region, run

REGRESSION = "crates/jiguang-cli/tests/event_pages.rs"
TOOLS = "crates/jiguang-platform/src/tools.rs"


def cli_edit(request, workspace, reference):
    facts = next(json.loads(row) for row in body_text(request).splitlines()
                 if row.startswith("{") and '"current_behavior_and_cli_source"' in row)
    assert facts["regression_to_create_after_cli_repair"] == REGRESSION, facts
    for tool in request["tools"]:
        if tool["name"] in ("read_file", "edit_file"):
            assert REGRESSION not in tool["parameters"]["properties"]["path"]["enum"]
    sources = facts["current_behavior_and_cli_source"]["source"]
    candidates = [
        ("crates/jiguang-cli/src/commands.rs", "        Action::Status {",
         "        Action::Status {", "        Action::Tasks {"),
        ("crates/jiguang-cli/src/inspection.rs", "pub(crate) async fn status(",
         "pub(crate) struct EventPage", "            println!("),
    ]
    calls = [call("read_file", "pending-regression", path=REGRESSION, start_line=1, end_line=20)]
    for path, old_start, new_start, stop in candidates:
        source = next(source for source in sources if source["path"] == path)
        old = region((workspace / path).read_text(), old_start, stop)
        new = region((reference / path).read_text(), new_start, stop)
        assert old.strip() != new.strip()
        calls.append(call("edit_file", path.rsplit("/", 1)[-1], path=path,
                          version_id=source["version_id"], edits=[{"old": old, "new": new}]))
    return calls


def module_edit(request, workspace, reference):
    facts = next(json.loads(row) for row in body_text(request).splitlines()
                 if row.startswith("{") and '"module_insertion_source"' in row)
    header = facts["module_insertion_source"]
    anchor = "pub mod command;"
    assert re.search(r"^\d+ \| pub mod command;$", header, re.MULTILINE), header
    definitions = region((reference / TOOLS).read_text(), "const SEARCH_PREVIEW_MAX_BYTES:",
                         "fn preview(text:")
    # The previous real terminal had a placeholder and a call with two undefined identifiers.
    assert "fn unused_placeholder() {}" in facts["source_observation"]["untrusted_source"]
    placeholder = "                fn unused_placeholder() {}\n"
    assert (workspace / TOOLS).read_text().count(anchor) == 1
    return [call("edit_file", "define-at-module-level", path=TOOLS,
                 version_id=facts["source_observation"]["version_id"], edits=[
                     {"old": anchor, "new": definitions + anchor},
                     {"old": placeholder, "new": ""},
                 ])]


def replay(binary, work, reference, out, subject):
    protocol, binding, profile, proposal = (
        ("responses", ["--provider", "openai", "--model", "gpt-6.2-sol"],
         "openai-responses-v9", cli_edit) if subject == "events" else
        ("messages", ["--provider", "deepseek", "--protocol", "messages", "--model",
                      "deepseek-flash", "--thinking", "enabled"],
         "deepseek-flash-messages-v19", module_edit)
    )
    cli = [binary, "--workspace", work, "--data-dir", out / "state"]
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG_ANCHOR_REPLAY_KEY"] = "loopback"
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "stop", message="Archive verified fixture.")]]

        def propose():
            fixture.outputs.insert(0, proposal(fixture.requests[0][0], work, reference))

        fixture.on_first = propose
        command = [*cli, "resume", *binding, "--profile", profile,
                   "--endpoint", fixture.endpoint(protocol), "--api-key-env", "JG_ANCHOR_REPLAY_KEY",
                   "--max-runs", "1", "--max-tokens", "65000", "--max-output-tokens", "5000",
                   "--max-input-bytes", "32000", "--request-timeout", "25"]
        with (out / "run.log").open("x") as log:
            result = subprocess.run(command, cwd=work, env=env, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=150)
        assert result.returncode == 1 and not fixture.outputs, (out / "run.log").read_text()
    rows = [json.loads(line) for line in subprocess.check_output(
        [*cli, "status", "--events"], env=env, cwd=work).splitlines()]
    current = [row for row in rows if row["run_id"] == rows[-1]["run_id"]]
    started = [row for row in current if row["kind"] == "tool_started"]
    edits = [row for row in started if row["intent"]["call"]["tool"] == "edit_file"]
    proofs = [row for row in current if row["kind"] == "tool_finished"
              and row["result"].get("verification_evidence")]
    assert len(edits) == (2 if subject == "events" else 1)
    assert proofs and all(row["seq"] > edits[-1]["seq"] for row in proofs)
    checks = [row["result"]["verification_evidence"] for row in proofs]
    assert all(check["exit_code"] == 0 for check in checks), checks
    observed = [check["criterion_id"] for check in checks]
    assert observed == (["behavior", "quality"] if subject == "events" else ["compile", "behavior"])
    if subject == "events":
        assert all(row["intent"]["call"].get("path") != REGRESSION for row in started)
    else:
        module_read = next(row for row in started if row["intent"]["call"] == {
            "tool": "read_file", "path": TOOLS, "start_line": 1, "end_line": 32,
        })
        assert module_read["seq"] < edits[0]["seq"]
        source = (work / TOOLS).read_text()
        assert re.search(r"^fn preview_search_match\(", source, re.MULTILINE)
        assert "fn unused_placeholder()" not in source
    return {"checks": observed, "writes": len(edits),
            "requests": [length for _, length in fixture.requests],
            "pending_read_omitted": subject == "events",
            "module_helper_inserted": subject == "search"}


def main():
    import repair_replay
    from unittest.mock import patch

    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "checkpoints", "matrix", "reference", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    with args.binary.open("rb") as binary:
        report = {"binary_sha256": hashlib.file_digest(binary, "sha256").hexdigest()}
    with patch.object(repair_replay, "replay", replay):
        for subject, case in (("events", "openai-events"), ("search", "deepseek-search")):
            report[case] = run(args.binary, args.checkpoints / case, args.matrix / case / "workspace",
                               args.reference / f"reference-{subject}" / "workspace",
                               args.out / case, subject)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
