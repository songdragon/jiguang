#!/usr/bin/env python3
"""Verify scripted repairs on the actual isolated compiler checkpoints."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[4]
TASKS = ROOT / "docs/tasks"
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call
from grade import migration


def region(text, start, stop):
    return text[text.index(start):text.index(stop, text.index(start))]


def gpt_calls(request, work, reference):
    data = next(json.loads(s) for s in body_text(request).splitlines()
                if s.startswith("{") and '"current_behavior_and_cli_source"' in s)
    sources = data["current_behavior_and_cli_source"]["source"]
    paths = ["crates/jiguang-cli/src/commands.rs", "crates/jiguang-cli/src/inspection.rs"]
    parts = [
        ("        Action::Status {", "        Action::Status {", "        Action::Tasks {"),
        ("pub(crate) async fn status(", "pub(crate) struct EventPage", "            println!("),
    ]
    edits = [call("verify", "duplicate", criterion_id="behavior")]
    for i, (path, (old_start, new_start, stop)) in enumerate(zip(paths, parts)):
        old = region((work / path).read_text(), old_start, stop)
        new = region((reference / path).read_text(), new_start, stop)
        source = next(source for source in sources if source["path"] == path)
        assert old.strip() != new.strip()
        edits.append(call("edit_file", f"write-cli-{i}", path=path,
                          version_id=source["version_id"], edits=[dict(old=old,new=new)]))
    return edits


def flash_calls(request, work, reference):
    path = "crates/jiguang-platform/src/tools.rs"
    old = "                use std::fmt::Write;\n                let _ = writeln!("
    assert (work / path).read_text().count(old) == 1
    code = region((reference / path).read_text(), "const SEARCH_PREVIEW_MAX_BYTES:", "fn preview(text:")
    local = "\n".join("                " + line if line else "" for line in code.splitlines())
    version = int(re.search(r'"version_id":(\d+)', body_text(request)).group(1))
    return [call("edit_file", "define-helper", path=path, version_id=version,
                 edits=[dict(old=old, new=local + "\n" + old)])]


def run(binary, checkpoint, work, reference, out, subject):
    out.mkdir()
    restored = work.with_name("workspace-jg134-original")
    assert not restored.exists()
    _, start = migration.paths_and_patch(work)
    assert start.encode() == (checkpoint / "judge/candidate.diff").read_bytes()
    shutil.copytree(checkpoint / "state", out / "state")
    work.rename(restored)
    try:
        shutil.copytree(restored, work, symlinks=True)
        result = replay(binary, work, reference, out, subject)
    finally:
        if work.exists():
            shutil.move(work, out / "workspace")
        restored.rename(work)
    assert migration.paths_and_patch(work)[1] == start
    result["original_checkpoint_unchanged"] = True
    return result


def replay(binary, work, reference, out, subject):
    env = {name: value for name, value in os.environ.items() if not name.endswith("_API_KEY")}
    env["JG_LOCAL_KEY"] = "loopback"
    cli = [binary, "--workspace", work, "--data-dir", out / "state"]
    protocol, profile, reply = (
        ("responses", "openai-responses-v9", gpt_calls) if subject == "events"
        else ("messages", "deepseek-flash-messages-v19", flash_calls)
    )
    binding = (["--provider", "openai", "--model", "gpt-6.2-sol"] if subject == "events"
               else ["--provider", "deepseek", "--protocol", "messages", "--model", "deepseek-flash",
                     "--thinking", "enabled"])
    with ProtocolFixture() as server:
        server.outputs = [[call("request_input", "stop", message="Archive verified repair.")]]
        server.on_first = lambda: server.outputs.insert(0, reply(server.requests[0][0],work,reference))
        args = [*cli, "resume", *binding, "--profile", profile, "--endpoint", server.endpoint(protocol),
                "--api-key-env", "JG_LOCAL_KEY", "--max-runs", "1", "--max-tools", "32",
                "--max-tokens", "50000", "--max-input-bytes", "32000", "--request-timeout", "25"]
        with (out/"run.log").open("x") as log:
            result = subprocess.run(args, env=env, cwd=work, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=100)
    assert result.returncode == 1 and len(server.requests) == 2, (out/"run.log").read_text()
    rows = [json.loads(s) for s in subprocess.check_output([*cli,"status","--events"],env=env).splitlines()]
    run_id = rows[-1]["run_id"]
    events = [row for row in rows if row["run_id"] == run_id]
    writes = [r["seq"] for r in events if r["kind"]=="tool_started" and r["intent"]["call"]["tool"]=="edit_file"]
    checks = [r for r in events if r["kind"]=="tool_finished" and r["result"].get("verification_evidence")]
    expected = "behavior" if subject == "events" else "compile"
    assert len(writes) == (2 if subject == "events" else 1), writes
    proofs = [r["result"]["verification_evidence"] for r in checks]
    assert [proof["criterion_id"] for proof in proofs].count(expected) == 1, proofs
    assert all(row["seq"] > max(writes) for row in checks)
    assert all(proof["exit_code"] == 0 for proof in proofs)
    return dict(writes=len(writes), verified=[proof["criterion_id"] for proof in proofs],
                verification_ran_after_writes=True, request_bytes=[size for _, size in server.requests])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "checkpoints", "matrix", "reference", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    args=parser.parse_args()
    args.out.mkdir()
    report={}
    for subject,case in [("events","openai-events"),("search","deepseek-search")]:
        report[case]=run(args.binary,args.checkpoints/case,args.matrix/case/"workspace",
                         args.reference/f"reference-{subject}"/"workspace",args.out/case,subject)
    print(json.dumps(report,indent=2))


if __name__=="__main__":
    main()
