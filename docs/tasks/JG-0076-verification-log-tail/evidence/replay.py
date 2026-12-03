#!/usr/bin/env python3
"""Replay a saved stderr artifact through the real Verify tool and Fake model."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def replay(binary, artifact, ledger):
    original_events = [json.loads(line) for line in ledger.read_text().splitlines()]
    original_result = next(row["result"] for row in original_events
                           if row["kind"] == "tool_finished")
    diagnostic = "unexpected argument '--run-id' found"
    captured = artifact.read_bytes()
    artifact_sha = hashlib.sha256(captured).hexdigest()
    assert any(log["id"] == artifact_sha and not log["truncated"]
               for log in original_result["artifacts"])
    assert diagnostic.encode() in captured and diagnostic not in original_result["output"]

    with TemporaryDirectory(prefix="jiguang-log-preview-") as temp:
        directory = Path(temp)
        workspace = directory / "workspace"
        workspace.mkdir()
        subprocess.run(["git", "init", "-q", "--template="], cwd=workspace, check=True)
        fixture = directory / "case.json"
        fixture.write_text(json.dumps([
            {"action": "tool", "call": {"tool": "verify", "criterion_id": "verify"}},
            {"action": "needs_input", "message": "End replay."},
        ]))
        criterion = {
            "id": "verify", "requirement": "Replay the saved verification diagnostic.",
            "argv": [sys.executable, "-I", "-c",
                     "import sys; sys.stderr.buffer.write(open(sys.argv[1], 'rb').read()); sys.exit(1)",
                     str(artifact)],
        }
        prefix = [binary, "--workspace", workspace, "--data-dir", directory / "state"]
        run = subprocess.run(
            [*prefix, "run", "Replay failed verifier stderr.", "--fake-script", fixture,
             "--accept", json.dumps(criterion)], capture_output=True, text=True, timeout=30,
        )
        assert run.returncode == 1, (run.stdout, run.stderr)
        lines = subprocess.check_output([*prefix, "status", "--events"], text=True)
        events = [json.loads(line) for line in lines.splitlines()]
        proof = next(event for event in events if event["kind"] == "tool_finished")
        result = proof["result"]
        next_request = next(row["seq"] for row in events
                            if row["kind"] == "model_started" and row["seq"] > proof["seq"])
        stderr = result["output"].split("\nstderr:\n", 1)[1]
        original_stderr = original_result["output"].split("\nstderr:\n", 1)[1]
        assert diagnostic in stderr and len(stderr.encode()) <= 2048
        assert result["status"] == "error" and result["verification_evidence"]["exit_code"] == 1
        assert result["artifacts"] == original_result["artifacts"]
        persisted = list((directory / "state").glob(f"**/artifacts/{artifact_sha}"))
        assert len(persisted) == 1 and persisted[0].read_bytes() == captured
        return {
            "artifact_sha256": artifact_sha, "artifact_bytes": len(captured),
            "diagnostic": diagnostic, "baseline_has_diagnostic": False,
            "baseline_preview_stderr_bytes": len(original_stderr.encode()),
            "candidate_has_diagnostic": True, "candidate_preview_stderr_bytes": len(stderr.encode()),
            "tool_result_seq": proof["seq"], "next_model_request_seq": next_request,
            "model_provider": "fake", "official_model_requests": 0,
        }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--artifact", type=Path, required=True)
    parser.add_argument("--ledger", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(replay(args.binary.resolve(), args.artifact.resolve(), args.ledger), indent=2))
