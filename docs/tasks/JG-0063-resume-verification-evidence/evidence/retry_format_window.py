"""Replay the format closeout with its recorded scope and a larger input window."""
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
root, case, runner = (Path(x).resolve() for x in sys.argv[1:])
sys.path.insert(0, str(root / "docs/tasks/JG-0062-regression-acceptance/evidence"))
from regression_checkpoint import live, migration, gate

old = json.loads((case / "limited-closeout.json").read_text())
before = json.loads(live.common.status(runner, case))
assert before["outcome"] == "blocked" and before["report"]["steps"] == before["report"]["tools"] == 0
assert old["first_tokens"] + old["remaining_tokens"] == 65000
assert old["final_message"].startswith("context_limit:")
assert before["run"]["user_input"].endswith(old["format_feedback"])
assert before["current_missing_checks"] == [{"criterion_id":"quality", "reason":"failed"}]

workspace = case / "workspace"
budget = old["finish_budget"].copy()
budget[budget.index("--max-input-bytes")+1] = "17500"
budget[budget.index("--max-output-tokens")+1] = "1000"
argv = [runner, "--workspace", workspace, "--data-dir", case / "state", "resume", before["task"]["id"],
        *live.provider_args("openai"), *budget]
code = live.common.run_live(argv, case / "retry-window.log", workspace, live.model_env("openai"))
trace = live.common.collect_trace(case, runner, code, before["task"]["id"], None)
from contextlib import redirect_stdout, redirect_stderr
with (case / "retry-window-judge.log").open("w") as log, redirect_stdout(log), redirect_stderr(log):
    migration.judge(case)
    regression = gate.evaluate(case)
grade = json.loads((case / "grade.json").read_text())
report = {
    "outcome": trace["outcome"], "exit": code, "budget": budget, "all_known_tokens": trace["known_tokens"],
    "coding_tokens": old["first_tokens"], "verified_criteria": trace["verified_criteria"],
    "final_snapshot": trace["current_snapshot"], "patch_score": grade,
    "regression_score": regression, "patch_sha256": live.common.sha(case / "changes.diff"),
}
report["delivered_within_65000"] = (report["outcome"] == "completed" and code == 0
                                   and report["all_known_tokens"] <= 65000
                                   and grade["pass"] and regression["pass"])
migration.write_json(case / "retry-window.json", report)
print(json.dumps(report))
