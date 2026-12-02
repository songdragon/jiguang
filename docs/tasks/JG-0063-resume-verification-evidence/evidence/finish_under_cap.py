import json
from pathlib import Path
import re
import shutil
import sys

sys.dont_write_bytecode = True
repo_root, trial_root, runner = (Path(x).resolve() for x in sys.argv[1:4])
provider = sys.argv[4]
tasks = repo_root / "docs/tasks"
sys.path.insert(0, str(tasks / "JG-0062-regression-acceptance/evidence"))
from regression_checkpoint import live, migration, gate
sys.path.insert(0, str(tasks / "JG-0058-verified-closeout-reserve/evidence"))
from closeout_reserve import closeout_gate, probe_checks

case = trial_root / f"gap-{provider}-handoff"
workspace = case / "workspace"
receipt = case / "receipt.json"
coding = json.loads(receipt.read_text())
original_status = json.loads(live.common.status(runner, case))
events = [json.loads(line) for line in live.common.status(runner, case, "--events").splitlines()]
assert closeout_gate(original_status, events) is None
assert coding["regression_score"]["pass"] and coding["first_write"]
assert len(coding["missing"]) == 1 and coding["missing"][0]["criterion_id"] == "quality"
assert original_status["report"]["workspace_snapshot"] == coding["final_snapshot"]
shutil.copyfile(receipt, case / "receipt-before-closeout.json")
check = None
scope = ""
if provider == "deepseek":
    status, check = probe_checks(case, runner, original_status, ["behavior", "regression", "quality"])
    assert check["stable"] and not status["current_missing_checks"]
    assert check["executed"] == [{"criterion_id":"quality", "exit_code":0, "verified_snapshot":True}]
else:
    quality_failure = next(row["result"]["output"] for row in reversed(events)
                           if (p := row.get("result", {}).get("verification_evidence"))
                           and p["criterion_id"] == "quality")
    location = re.search(r"(?m)^Diff in (.*):([0-9]+):", quality_failure)
    assert location and Path(location[1]).is_relative_to(workspace)
    path = Path(location[1]).relative_to(workspace)
    removals = [line[1:] for line in quality_failure.splitlines() if line.startswith("- ")]
    additions = [line[1:] for line in quality_failure.splitlines() if line.startswith("+ ")]
    assert len(removals) == 1 and additions
    scope = (
        f"The current only failed check is rustfmt at {path}:{location[2]}. "
        "Read a narrow range there, use edit_file with its current version, apply the exact formatter change, "
        "then run verify for behavior, regression and quality in one batch. Source code behavior and regression "
        "already independently passed. Keep every other line intact.\n"
        + "\n".join("-" + line for line in removals) + "\n"
        + "\n".join("+" + line for line in additions)
    )
available = 65000 - coding["known_tokens"]
tool_allowance = 21 - original_status["report"]["tools"] - (len(check["executed"]) if check else 0)
step_allowance = 18 - original_status["report"]["steps"]
budget = ["--max-runs", "1", "--max-steps", str(step_allowance), "--max-tools", str(tool_allowance),
          "--max-tokens", str(available), "--max-input-bytes", "12000",
          "--max-output-tokens", "2000", "--timeout", "100"]
argv = [runner, "--workspace", workspace, "--data-dir", case / "state", "resume", original_status["task"]["id"],
        *live.provider_args(provider), *budget]
if scope:
    argv.extend(["--input", scope])
code = live.common.run_live(argv, case / "limited-closeout.log", workspace, live.model_env(provider))
trace = live.common.collect_trace(case, runner, code, original_status["task"]["id"], None)
final = json.loads(live.common.status(runner, case))
with (case / "limited-judge.log").open("w") as log:
    from contextlib import redirect_stdout, redirect_stderr
    with redirect_stdout(log), redirect_stderr(log):
        migration.judge(case)
        regression = gate.evaluate(case)
judgement = json.loads((case / "grade.json").read_text())
result = {
    "provider": provider, "first_outcome": coding["outcome"], "first_tokens": coding["known_tokens"],
    "remaining_tokens": available, "finish_budget": budget, "current_quality_probe": check,
    "format_feedback": scope or None, "final_outcome": final["outcome"],
    "final_message": final["report"]["message"], "trace_model_requests": trace["model_requests"],
    "combined_known_tokens": trace["known_tokens"], "final_checks": trace["verified_criteria"],
    "exit_code": code, "independent_checks": judgement, "independent_regression": regression,
    "combined_tokens_within_cap": trace["known_tokens"] <= 65000,
}
result["delivered"] = (code == 0 and final["outcome"] == "completed" and judgement["pass"] and regression["pass"]
                       and result["combined_tokens_within_cap"])
migration.write_json(case / "limited-closeout.json", result)
print(json.dumps(result, indent=2))
