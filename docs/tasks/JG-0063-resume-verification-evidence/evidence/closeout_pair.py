import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import sys

sys.dont_write_bytecode = True
root, source_root, output, baseline_binary, candidate_binary = (Path(x).resolve() for x in sys.argv[1:6])
provider = sys.argv[6]
sys.path.insert(0, str(root / "docs/tasks/JG-0062-regression-acceptance/evidence"))
from regression_checkpoint import live, migration
from historical_closeout import original_failure

source = (source_root / f"headroom-{provider}").resolve()
repo = source / "workspace"
source_state = source / "state"
source_db, = source_state.glob("*/tasks.sqlite3")
prefix_end = {"openai": 138, "deepseek": 104}[provider]
proof_report = json.loads((source / "receipt.json").read_text())
criteria = {"behavior", "quality", "regression"}
sha256 = lambda data: hashlib.sha256(data).hexdigest()
patch = lambda: migration.paths_and_patch(repo)[1].encode()
assert sha256(patch()) == proof_report["patch_sha256"]
assert proof_report["patch_score"]["pass"] and proof_report["regression_score"]["pass"]

budget = ["--max-runs", "1", "--max-steps", "2", "--max-tools", "1",
          "--max-tokens", "20000", "--max-input-bytes", "9000",
          "--max-output-tokens", "2500", "--timeout", "100"]
results = []
before = patch()
for arm, runner in (("control", baseline_binary), ("history", candidate_binary)):
    case = output / f"{provider}-{arm}"
    case.mkdir()
    state = case / "state"
    shutil.copytree(source_state, state)
    db = state / source_db.relative_to(source_state)
    with sqlite3.connect(db) as isolated:
        isolated.execute("DELETE FROM events WHERE seq > ?", (prefix_end,))
        isolated.execute("UPDATE tasks SET version = ?", (prefix_end,))
        rows = [json.loads(data) for data, in isolated.execute("SELECT envelope FROM events ORDER BY seq")]
    assert rows[-1]["seq"] == prefix_end
    task = rows[0]["task_id"]
    argv = [runner, "--workspace", repo, "--data-dir", state]
    def status(flag="--json"):
        out = migration.succeeded(migration.run([*argv, "status", task, flag], repo))
        return json.loads(out) if flag=="--json" else [json.loads(l) for l in out.splitlines()]
    initial = status()
    assert not initial["current_missing_checks"]
    assert initial["task"]["revision"] == 2
    assert not initial["pending_operation"]
    inherited_input = initial["run"]["user_input"]
    assert "E0432" not in inherited_input
    original = original_failure(rows, initial)
    assert original["seq"] == 7
    code = live.common.run_live(
        [*argv, "resume", task, *live.provider_args(provider), *budget],
        case / "run.log", repo, live.model_env(provider))
    end_status = status()
    appended = status("--events")[prefix_end:]
    start = next(event for event in appended if event["kind"] == "run_started" and event["run"]["id"] == end_status["run"]["id"])
    requests = [e for e in appended if e["kind"] == "model_started"]
    report = end_status["report"]
    summary = {
        "arm": arm, "provider": provider, "binary_sha256": live.common.sha(runner),
        "retained_ledger_events": prefix_end, "checkpoint_snapshot": proof_report["final_snapshot"],
        "archived_original_failure": original, "prefix_sha256": sha256(json.dumps(rows, sort_keys=True).encode()),
        "outcome": end_status["outcome"], "terminal_message": report["message"],
        "known_tokens": report["known_tokens"], "request_bytes": [e["input_bytes"] for e in requests],
        "compact_completion": [e.get("completion_only", False) for e in requests],
        "final_snapshot": report["workspace_snapshot"],
        "checks": sorted(e["criterion_id"] for e in report["verified_checks"]),
        "exit": code, "tool_calls": report["tools"], "same_patch": patch() == before,
        "budget": budget, "user_input": start["run"]["user_input"], "patch_sha256": sha256(before),
    }
    assert summary["user_input"] == inherited_input and summary["tool_calls"] == 0
    assert summary["same_patch"] and summary["checkpoint_snapshot"] == summary["final_snapshot"]
    assert set(summary["checks"]) == criteria
    migration.write_json(case / "receipt.json", summary)
    results.append(summary)
    print(json.dumps(summary, ensure_ascii=False), flush=True)
migration.write_json(output / f"{provider}-pair.json", results)
