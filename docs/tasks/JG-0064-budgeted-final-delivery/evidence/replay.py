#!/usr/bin/env python3
"""Resume the same frozen JG-0063 workspace and copy only its task state per run."""

import argparse
import json
from pathlib import Path
import shutil
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2]
                       / "JG-0062-regression-acceptance" / "evidence"))
from regression_checkpoint import gate, live, migration


def replay(source, output, runner, provider):
    output.mkdir()
    state = output / "state"
    shutil.copytree(source / "state", state)
    workspace = source / "workspace"
    before = migration.paths_and_patch(workspace)
    args = [runner, "--workspace", workspace, "--data-dir", state]

    def inspect(flag, as_json=True):
        text = migration.succeeded(migration.run([*args, "status", flag], workspace))
        return json.loads(text) if as_json else [json.loads(line) for line in text.splitlines()]

    initial = inspect("--json")
    prior = inspect("--events", False)
    limits = json.loads((source / "limited-closeout.json").read_text())
    assert initial["report"]["workspace_snapshot"]
    assert initial["report"]["steps"] == initial["report"]["tools"] == 0
    assert initial["outcome"] in {"budget_exhausted", "blocked"}
    missing = initial["current_missing_checks"]
    assert missing == ([{"criterion_id": "quality", "reason": "failed"}] if provider == "openai" else [])
    budget = limits["finish_budget"].copy()
    if provider == "openai":
        budget[budget.index("--max-input-bytes")+1] = "17500"
        budget[budget.index("--max-output-tokens")+1] = "1000"
    code = live.common.run_live(
        [*args, "resume", initial["task"]["id"], *live.provider_args(provider), *budget],
        output / "run.log", workspace, live.model_env(provider))
    final = inspect("--json")
    report = final["report"]
    patch = migration.paths_and_patch(workspace)
    (output / "changes.diff").write_text(patch[1])
    model_calls = [event for event in inspect("--events", False)[len(prior):]
                   if event["kind"] == "model_started"]
    evidence = {
        "provider": provider, "binary_sha256": live.common.sha(runner), "budget": budget,
        "initial_snapshot": initial["report"]["workspace_snapshot"],
        "missing_before": missing, "final_snapshot": report["workspace_snapshot"],
        "outcome": final["outcome"], "message": report["message"], "exit": code,
        "request_bytes": [event["input_bytes"] for event in model_calls],
        "reservations": [event.get("token_reservation") for event in model_calls],
        "completion_only": [event.get("completion_only", False) for event in model_calls],
        "known_tokens": report["known_tokens"], "tools": report["tools"],
        "total_known_tokens": report["known_tokens"] + limits["first_tokens"],
        "verified": [proof["criterion_id"] for proof in report["verified_checks"]],
        "patch_sha256": live.common.sha(output / "changes.diff"), "unchanged": before == patch,
    }
    migration.write_json(output / "receipt.json", evidence)
    print(json.dumps(evidence, ensure_ascii=False, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--runner", required=True, type=Path)
    parser.add_argument("--provider", choices=("openai", "deepseek"), required=True)
    args = parser.parse_args()
    replay(args.source.resolve(strict=True), args.out.resolve(), args.runner.resolve(strict=True),
           args.provider)


if __name__ == "__main__":
    main()
