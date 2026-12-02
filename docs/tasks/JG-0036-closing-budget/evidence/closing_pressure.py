"""Compare real closeout requests on the same preverified semver patch under a tight budget."""

from collections import Counter
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

lab = Path(__file__).resolve().parent
case = Path(sys.argv[1]).resolve()
arm, provider = sys.argv[2:4]
root = Path(sys.argv[4]).resolve()
binary = (Path(sys.argv[5]).resolve() if len(sys.argv) > 5 else
          lab / ("compaction-target" if arm == "control" else "closing-target") / "debug/jiguang")
deepseek_profile = sys.argv[6] if len(sys.argv) > 6 else "deepseek-flash-messages-v6"
root.mkdir()
repo = root / "semver"
source = case / "semver-1.0.28"
state = root / "state"
subprocess.run(["git", "-c", "core.hooksPath=/dev/null", "clone", "-q", "--no-local",
                "--template=", source, repo], check=True)
patch = subprocess.check_output(["git", "diff", "--binary", "HEAD"], cwd=source)
subprocess.run(["git", "apply"], input=patch, cwd=repo, check=True)
subprocess.run(["git", "remote", "remove", "origin"], cwd=repo, check=True)
verifier = root / "verifier"
verifier.mkdir()
shutil.copytree(case / "verifier/tests", verifier / "tests")
for name in ("Cargo.lock", "check_parse_docs.py"):
    shutil.copyfile(case / "verifier" / name, verifier / name)
manifest = (case / "verifier/Cargo.toml").read_text()
(verifier / "Cargo.toml").write_text(manifest.replace(str(source), str(repo)))
script = root / "seed.json"
calls = [
    *({"tool": "read_file", "path": path, "start_line": start, "end_line": end}
      for path, start, end in [("src/parse.rs", 1, 160), ("src/parse.rs", 180, 365),
                               ("src/lib.rs", 330, 450), ("src/lib.rs", 451, 550)]),
    {"tool": "verify", "criterion_id": "behavior"},
    {"tool": "verify", "criterion_id": "docs"},
]
script.write_text(json.dumps([{"action": "tool", "call": call} for call in calls]))
criteria = [
    {"id": "behavior", "requirement": "Public and independent holdout checks pass.",
     "argv": ["cargo", "test", "--offline", "--locked", "--manifest-path", str(verifier / "Cargo.toml")]},
    {"id": "docs", "requirement": "The three public parse methods document the lowercase v prefix.",
     "argv": [sys.executable, "-I", str(verifier / "check_parse_docs.py")]},
]
env = {key: os.environ[key] for key in ("PATH", "HOME", "TMPDIR", "LANG") if key in os.environ}
common = [str(binary), "--workspace", str(repo), "--data-dir", str(state)]
accept = [item for criterion in criteria for item in ("--accept", json.dumps(criterion))]
goal = ("Review the final semver patch for lowercase v parsing and its public docs. "
        "This is the closeout of an already implemented patch. "
        "Report completion if the verified workspace meets the requirements.")
seed = [*common, "run", goal, "--constraint", "Keep the verified workspace unchanged.",
        "--fake-script", str(script), "--max-steps", str(len(calls)), *accept]
with (root / "seed.log").open("wb") as log:
    first = subprocess.run(seed, env=env, cwd=repo, stdout=log, stderr=subprocess.STDOUT, timeout=45)
status = json.loads(subprocess.check_output([*common, "status", "--json"], env=env, cwd=repo, text=True))
assert first.returncode == 1 and status["outcome"] == "budget_exhausted"
assert {check["criterion_id"] for check in status["report"]["verified_checks"]} == {"behavior", "docs"}
models = {
    "openai": ("OPENAI_API_KEY", ["--provider", "openai", "--model", "gpt-6.2-sol",
                                 "--profile", "openai-responses-v2"]),
    "deepseek": ("DEEPSEEK_API_KEY", ["--provider", "deepseek", "--model", "deepseek-flash",
                                     "--protocol", "messages", "--thinking", "enabled",
                                     "--profile", deepseek_profile]),
}
credential, model = models[provider]
resume = [*common, "resume", status["task"]["id"], *model, "--max-steps", "5",
          "--max-tools", "4", "--max-tokens", "7500", "--max-output-tokens", "5000",
          "--timeout", "120"]
with (root / "resume.log").open("wb") as log:
    subprocess.run(resume, env={**env, credential: os.environ[credential]}, cwd=repo,
                   stdout=log, stderr=subprocess.STDOUT, timeout=140)
finished = json.loads(subprocess.check_output(
    [*common, "status", "--json"], env=env, cwd=repo, text=True))
events = list(map(json.loads, subprocess.check_output(
    [*common, "status", "--events"], env=env, cwd=repo, text=True).splitlines()))
trace = [event for event in events if event["run_id"] == finished["run"]["id"]]
starts = [event for event in trace if event["kind"] == "model_started"]
assert starts and finished["run"]["resumed_from"] == status["run"]["id"]
assert subprocess.check_output(["git", "diff", "--binary", "HEAD"], cwd=repo) == patch
summary = {
    "arm": arm, "provider": provider, "task_id": finished["task"]["id"], "outcome": finished["outcome"],
    "profile": finished["run"]["profile"],
    "started_with_compact_closeout": starts[0].get("completion_only", False),
    "initial_input_bytes": starts[0]["input_bytes"],
    "initial_reservation": starts[0]["token_reservation"],
    "run_tokens": finished["report"]["known_tokens"], "requests": finished["report"]["steps"],
    "tools": dict(Counter(e["intent"]["call"]["tool"] for e in trace if e["kind"]=="tool_started")),
    "verified_ids": [c["criterion_id"] for c in finished["report"]["verified_checks"]],
    "shared_snapshot": status["report"]["workspace_snapshot"] == finished["report"]["workspace_snapshot"],
}
(root / "summary.json").write_text(json.dumps(summary, indent=2)+"\n")
print(summary)
