#!/usr/bin/env python3
"""Use the remaining original model budget after checking an eligible missing criterion."""
import argparse
import json
from pathlib import Path
import shutil

from replay_compiler import live, migration, peer, seed, status, tool


def run(case, out, runner, with_check):
    prep = json.loads((case / "prepared.json").read_text())
    cwd = Path(prep["workspace"])
    out.mkdir()
    shutil.copytree(case / "state", out / "state")
    base = [runner, "--workspace", cwd, "--data-dir", out / "state"]
    before = status(base, cwd)
    report = before["report"]
    assert before["outcome"] == "budget_exhausted"
    assert before["current_missing_checks"] == [{"criterion_id": "quality", "reason": "not_run"}]
    assert before["pending_operation"] is None and before["pending_batch"] is None
    assert report["known_tokens"] < 65000
    snapshot = report["workspace_snapshot"]
    if with_check:
        after_check = seed(base, cwd, out, ["resume", before["task"]["id"], "--provider", "fake", "--profile", "baseline"],
                           [tool("verify", criterion_id="quality")], "verified")
        assert not after_check["current_missing_checks"]
        assert after_check["report"]["workspace_snapshot"] == snapshot
        assert after_check["report"]["known_tokens"] == 0 and after_check["report"]["tools"] == 1
    events = status(base, cwd, "--events")
    remaining = 65000 - report["known_tokens"]
    budget = ["--max-runs", "1", "--max-steps", str(20 - report["steps"]),
              "--max-tools", str(24 - report["tools"] - int(with_check)),
              "--max-tokens", str(remaining), "--max-input-bytes", "12000", "--max-output-tokens", "1600"]
    code = live.common.run_live([*base, "resume", before["task"]["id"], *live.provider_args("deepseek"), *budget],
                                out / "run.log", cwd, live.model_env("deepseek"))
    final = status(base, cwd)
    since = status(base, cwd, "--events")[len(events):]
    after = final["report"]
    independent = json.loads((case / "independent.json").read_text())
    patch = peer.git(cwd, "diff", "--no-ext-diff", "--no-textconv", "--binary", "HEAD")
    assert patch == (case / "candidate.diff").read_text()
    assert after["workspace_snapshot"] == snapshot
    data = {
        "automatic_verification": with_check, "runner_sha256": live.common.sha(runner),
        "budget": budget, "prior_tokens": report["known_tokens"], "known_tokens": after["known_tokens"],
        "total_tokens": report["known_tokens"] + after["known_tokens"],
        "outcome": final["outcome"], "message": after["message"], "exit": code,
        "verified_criteria": [x["criterion_id"] for x in after["verified_checks"]],
        "request_bytes": [e["input_bytes"] for e in since if e["kind"] == "model_started"],
        "unchanged_patch_sha256": independent["patch_sha256"],
        "independent": independent, "snapshot": snapshot,
    }
    migration.write_json(out / "receipt.json", data)
    print(json.dumps(data, indent=2))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--case", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--runner", type=Path, required=True)
    p.add_argument("--verify", action="store_true")
    a = p.parse_args()
    run(a.case.resolve(strict=True), a.out.resolve(), a.runner.resolve(strict=True), a.verify)


if __name__ == "__main__":
    main()
