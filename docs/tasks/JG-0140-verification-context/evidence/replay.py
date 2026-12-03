#!/usr/bin/env python3
"""Capture the first wire request from each recorded checkpoint using both builds."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0123-regression-fixture-evidence/evidence"))
from replay_fixtures import ProtocolFixture, body_text, call
from checkpoint_projection import migration

BINDINGS = {
    "openai-events": ("openai", "responses", "gpt-6.2-sol", "openai-responses-v9", []),
    "deepseek-search": ("deepseek", "messages", "deepseek-flash", "deepseek-flash-messages-v19",
                        ["--thinking", "enabled"]),
    "glm-search": ("anthropic", "messages", "glm-5.4", "baseline", []),
}


def replay(binary, work, checkpoint, out, case, byte_limit):
    out.mkdir()
    frozen = (checkpoint / "judge/candidate.diff").read_bytes()
    assert migration.paths_and_patch(work)[1].encode() == frozen
    shutil.copytree(checkpoint / "state", out / "state")
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG_VERIFICATION_REPLAY_KEY"] = "loopback"
    cli = [binary, "--workspace", work, "--data-dir", out / "state"]
    provider, protocol, model, profile, options = BINDINGS[case]
    with ProtocolFixture() as fixture:
        fixture.outputs = [[call("request_input", "capture", message="Archive the next request.")]]
        with (out / "run.log").open("x") as log:
            subprocess.run(
                [*cli, "resume", "--provider", provider, "--protocol", protocol, "--model", model,
                 "--profile", profile, "--endpoint", fixture.endpoint(protocol), *options,
                 "--api-key-env", "JG_VERIFICATION_REPLAY_KEY", "--max-runs", "1", "--max-steps", "1",
                 "--max-tokens", "50000", "--max-output-tokens", "4500",
                 "--max-input-bytes", str(byte_limit)], env=env, cwd=work, stdout=log,
                stderr=subprocess.STDOUT, timeout=50,
            )
    assert migration.paths_and_patch(work)[1].encode() == frozen
    assert len(fixture.requests) <= 1, (out / "run.log").read_text()
    if not fixture.requests:
        return {"sent": False}
    request, size = fixture.requests[0]
    body = body_text(request)
    rows = [json.loads(line) for line in body.splitlines() if line.startswith("{")]
    failure = next((row for row in rows if "failed_registered_checks" in row), {})
    source = next((row["source_view"] for row in rows if "source_view" in row), [])
    return dict(sent=True, input_bytes=size, tools=[tool["name"] for tool in request.get("tools", [])],
                failed_checks=[row["criterion_id"] for row in failure.get("failed_registered_checks", [])],
                run_id_contract="Task creation and revision events have null run_id" in body,
                retained_clippy="constant `SEARCH_LITERAL_MIN_BYTES` is never used" in body,
                retained_format="                fn unused_placeholder() {}" in body,
                retained_behavior="matching literal was omitted" in body,
                retained_patch_anchor=any(row.get("expected_sha256") and row.get("source")
                                          for row in source if row["path"].endswith("/tools.rs")))


def compare_checkpoint(args, case):
    checkpoint = args.checkpoints / case
    work = args.matrix / case / "workspace"
    original_paths, original_patch = migration.paths_and_patch(work)
    original = original_patch.encode()
    archived = (checkpoint / "judge/candidate.diff").read_bytes()
    manifest = json.loads((checkpoint / "judge/case.json").read_text())
    assert migration.git(work, "rev-parse", "HEAD").strip() == manifest["commit"]
    byte_limit = 13000 if case == "glm-search" else 32000

    def compare():
        return {label: replay(binary, work, checkpoint, args.out / f"{label}-{case}", case, byte_limit)
                for label, binary in (("baseline", args.baseline), ("candidate", args.candidate))}

    if original == archived:
        return compare()

    # Stored check arguments use this exact path. Replace only an isolated test workspace.
    saved = work.with_name("workspace-jg140-before-replay")
    assert not saved.exists()
    work.rename(saved)
    try:
        shutil.copytree(saved, work, symlinks=True)
        reference = checkpoint / "judge/workspace"
        reference_paths, _ = migration.paths_and_patch(reference)
        assert original_paths == reference_paths, (original_paths, reference_paths)
        for status in reference_paths:
            source, target = reference / status[3:], work / status[3:]
            assert source.is_file() and target.is_file() and not target.is_symlink()
            target.write_bytes(source.read_bytes())
        result = compare()
    finally:
        if work.exists():
            shutil.move(work, args.out / f"restored-{case}")
        saved.rename(work)
    assert migration.paths_and_patch(work)[1].encode() == original
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "checkpoints", "matrix", "out"):
        parser.add_argument(f"--{name}", type=lambda arg: Path(arg).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    with ThreadPoolExecutor(max_workers=3) as pool:
        cases = dict(zip(BINDINGS, pool.map(lambda case: compare_checkpoint(args, case), BINDINGS)))
    results = {
        label: {"binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
                **{case: runs[label] for case, runs in cases.items()}}
        for label, binary in (("baseline", args.baseline), ("candidate", args.candidate))
    }
    candidate = results["candidate"]
    assert candidate["openai-events"]["run_id_contract"], candidate["openai-events"]
    assert candidate["openai-events"]["tools"] == ["edit_file"]
    assert candidate["deepseek-search"]["retained_clippy"] and candidate["deepseek-search"]["retained_format"]
    assert candidate["glm-search"]["retained_behavior"] and candidate["glm-search"]["retained_patch_anchor"]
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
