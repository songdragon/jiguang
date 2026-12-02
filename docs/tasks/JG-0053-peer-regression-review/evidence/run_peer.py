"""Run Jiguang from an already prepared peer case with its public checks."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import time

sys.dont_write_bytecode = True
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("repo", type=Path)
parser.add_argument("case", type=Path)
parser.add_argument("binary", type=Path)
parser.add_argument("provider", choices=("openai", "deepseek"))
args = parser.parse_args()
sys.path.insert(0, str(args.repo / "evals"))
from rust_project import checks_on_final_snapshot, local_env, observe, reproduced_before_edit, run, write_json

case = args.case.resolve()
binary = args.binary.resolve(strict=True)
task = (case / "task.txt").read_text()
goal, checks = task.strip().split("\n\nRun these registered acceptance commands from the worktree root.\n")
worktree, _ = goal.split("\n\n", 1)
workspace = Path(worktree.split(" Git workspace at ", 1)[1].split(". Change only ", 1)[0])
base = [str(binary), "--workspace", str(workspace), "--data-dir", str(case / "state")]
budget = ["--max-steps", "22", "--max-tools", "24", "--max-tokens", "130000",
          "--max-output-tokens", "6000", "--max-input-bytes", "110000",
          "--request-timeout", "45", "--timeout", "220"]
profiles = {
    "openai": ["--model", "gpt-6.2-sol", "--protocol", "responses", "--profile", "openai-responses-v2"],
    "deepseek": ["--model", "deepseek-flash", "--protocol", "messages",
                 "--profile", "deepseek-flash-messages-v7", "--thinking", "enabled"],
}
env = local_env()
for name in ("HOME", f"{args.provider.upper()}_API_KEY"):
    env[name] = os.environ[name]
keys = []
command = [*base, "run", goal, "--provider", args.provider, *profiles[args.provider], *budget]
for index, line in enumerate(checks.splitlines(), 1):
    name, argv = line.split(": ", 1)
    keys.append(f"check-{index}")
    command.extend(["--verify", json.dumps(shlex.split(argv))])
    command.extend(["--constraint", f"Use the built-in verify for {name} as {keys[-1]}."])
write_json(case / "argv.json", command)

started = time.monotonic()
exit_code = run(command, case / "run.log", workspace, env, 240)
seconds = round(time.monotonic() - started, 3)
safe_env = local_env()
for option, name in (("--json", "status.json"), ("--events", "events.jsonl")):
    with (case / name).open("wb") as out:
        subprocess.run([*base, "status", option], env=safe_env, stdout=out, check=True, timeout=10)
status = json.loads((case / "status.json").read_text())
events = [json.loads(line) for line in (case / "events.jsonl").read_text().splitlines()]
checks_verified = checks_on_final_snapshot(status)
summary = {
    "runner_sha256": sha256(binary.read_bytes()).hexdigest(),
    "profile_argv": profiles[args.provider],
    "budget_cli": budget,
    "task_id": status["task"]["id"],
    "outcome": status["outcome"],
    "cli_exit": exit_code,
    "seconds": seconds,
    "pre_edit_failure_reproduced": reproduced_before_edit(status, events, 101),
    "required_criteria": keys,
    "verified_criteria_on_final_snapshot": checks_verified,
    "runner_pass": exit_code == 0 and status["outcome"] == "completed" and sorted(checks_verified) == keys,
    **observe(events),
}
write_json(case / "run-summary.json", summary)
print(json.dumps(summary, indent=2))
raise SystemExit(not summary["runner_pass"])
