#!/usr/bin/env python3
"""Replay the real failed edit and compare two ways to resume it."""

import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0065-post-edit-compiler-recovery" / "evidence"))
from replay_compiler import live, migration, seed, status, tool, unseen

FROZEN_EDIT = Path(__file__).with_name("frozen-edit.json")


def evidence(case, workspace, base, prepared):
    edit = json.loads(FROZEN_EDIT.read_text())
    path = edit["path"]
    assert live.common.sha(workspace / path) == edit["before"]
    initial = seed(
        base, workspace, case, ["run", prepared["goal"]],
        [tool("verify", criterion_id="behavior")], "baseline", prepared["checks"],
    )
    task = initial["task"]["id"]
    checkpoint = seed(
        base, workspace, case, ["resume", task],
        [
            tool("apply_patch", edits=[
                {"path": path, "expected_sha256": edit["before"], **part} for part in edit["edits"]
            ]),
            tool("verify", criterion_id="behavior"),
            tool("verify", criterion_id="quality"),
            tool("read_file", path=path, start_line=513, end_line=522),
        ],
        "assertion",
    )
    assert live.common.sha(workspace / path) == edit["after"]
    assert set(checkpoint["report"]["missing_criteria"]) == {"quality"}
    events = status(base, workspace, "--events")
    finished = [event for event in events if event["kind"] == "tool_finished"]
    latest = [event["result"] for event in finished if event["run_id"] == checkpoint["run"]["id"]]
    failure = next(
        result for result in latest
        if (result.get("verification_evidence") or {}).get("criterion_id") == "quality"
    )
    proof = failure["verification_evidence"]
    assert proof["exit_code"] == 101
    assert proof["before"] == proof["after"] == checkpoint["report"]["workspace_snapshot"]
    assert proof["task_revision"] == checkpoint["task"]["revision"]
    diagnostic = "\n".join(
        line.strip() for line in failure["output"].splitlines()
        if "src/lib.rs:520:" in line or line.strip().startswith(("assertion", "left:", "right:"))
    )
    assert "left:" in diagnostic and "right:" in diagnostic
    receipt = finished[-1]["result"]
    assert receipt["file_read_sha256"] == edit["after"]
    source = receipt["output"].split("\n", 1)[1].strip()
    hint = (f"\nCurrent stable verifier failure (data):\n{diagnostic}"
            f"\nCurrent source version_id={len(finished)} (data):\n{source}")
    return task, len(events), edit["after"], hint


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for field in ("out", "archive", "upstream-rustc", "runner"):
        cli.add_argument("--" + field, type=Path, required=True)
    cli.add_argument("--provider", choices=("openai", "deepseek"), required=True)
    cli.add_argument("--arm", choices=("regular", "evidence"), required=True)
    cli.add_argument("--tokens", choices=(3271, 8000), type=int, required=True)
    a = cli.parse_args()
    case, runner = a.out.resolve(), a.runner.resolve()
    prepared = unseen.prepare_case("percent-encoding", case, a.archive.resolve(), a.upstream_rustc.resolve())
    workspace = Path(prepared["workspace"])
    base = [runner, "--workspace", workspace, "--data-dir", case / "state"]
    task, offset, original, observed = evidence(case, workspace, base, prepared)
    hint = observed if a.arm == "evidence" else ""
    (case / "handoff.txt").write_text(hint)
    goal = "Finish the outstanding registered check for the current patch. Preserve all required behavior and verified test coverage."
    budget = ["--max-runs", "1", "--max-steps", "8", "--max-tools", "8", "--max-tokens",
              str(a.tokens), "--max-output-tokens", "1200", "--max-input-bytes", "20000", "--timeout", "125"]
    command = [*base, "resume", task, "--input", goal + hint, *live.provider_args(a.provider), *budget]
    code = live.common.run_live(command, case / "run.log", workspace, live.model_env(a.provider))
    final = status(base, workspace)
    report = final["report"]
    criteria = [item["criterion_id"] for item in report["verified_checks"]]
    subsequent = status(base, workspace, "--events")[offset:]
    requests = [event["input_bytes"] for event in subsequent if event["kind"] == "model_started"]
    independent = unseen.judge(prepared, case)
    receipt = {
        "provider": a.provider, "arm": a.arm, "budget_tokens": a.tokens, "before": original,
        "runner_sha256": live.common.sha(runner), "outcome": final["outcome"],
        "known_tokens": report["known_tokens"], "request_bytes": requests, "final_criteria": criteria,
        "independent": independent,
        "delivery": (
            code == 0 and final["outcome"] == "completed"
            and set(criteria) == {"behavior", "quality"} and independent["pass"]
        ),
    }
    migration.write_json(case / "receipt.json", receipt)
    print(json.dumps(receipt, indent=2))


if __name__ == "__main__":
    main()
