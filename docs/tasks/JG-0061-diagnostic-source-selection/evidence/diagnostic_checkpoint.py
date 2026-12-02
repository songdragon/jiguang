#!/usr/bin/env python3
"""Compare three ways of resuming the same real Clippy failure."""

import argparse
from hashlib import sha256
import json
import re
from pathlib import Path
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
sys.path.insert(0, str(TASKS / "JG-0043-pending-check-focus" / "evidence"))
import checkpoint


FIXTURE = TASKS / "JG-0060-final-quality-recovery" / "evidence"
PATCH = FIXTURE / "clippy-checkpoint.diff"
CRITERION = "quality"
WINDOW_LIMIT = 4
MANUAL = (
    ("crates/jiguang-cli/src/commands.rs", 195, 212),
    ("crates/jiguang-cli/src/inspection.rs", 1, 14),
    ("crates/jiguang-cli/src/inspection.rs", 78, 140),
    ("crates/jiguang-cli/src/render.rs", 278, 296),
)
RUST_SPAN = re.compile(r"^[ \t]*(?:-->|:::)[ \t]+(.+\.rs):([1-9][0-9]{0,6}):[1-9][0-9]*[ \t]*$", re.M)
FORMAT_SPAN = re.compile(r"^Diff in (.+\.rs):([1-9][0-9]{0,6}):[ \t]*$", re.M)
SEARCH_HIT = re.compile(r"^(.+\.rs):([1-9][0-9]{0,6}):", re.M)
RUST_FN = re.compile(r"^[ \t]*(\d+)[ \t]*\|[^\n]*?\bfn[ \t]+([a-zA-Z_][a-zA-Z_0-9]*)\b", re.M)
ARTIFACT_LINE = re.compile(r"^\d+ \| ", re.M)
BUDGET = checkpoint.BUDGET.copy()
TOOL_LIMIT_INDEX = BUDGET.index("--max-tools") + 1
MODEL_TOOLS = int(BUDGET[TOOL_LIMIT_INDEX]) - WINDOW_LIMIT
BUDGET[TOOL_LIMIT_INDEX] = str(MODEL_TOOLS)


def current_failure(status, events, criterion):
    if {"criterion_id": criterion, "reason": "failed"} not in status["current_missing_checks"]:
        return None
    task = status["task"]
    snapshot = status["report"]["workspace_snapshot"]
    if snapshot is None or any(status[key] is not None
                               for key in ("pending_operation", "pending_batch", "pending_approval")):
        return None
    command = next((item["argv"] for item in task["acceptance_criteria"] if item["id"] == criterion), None)
    if command is None:
        return None
    for row in reversed(events):
        if row["kind"] != "tool_finished" or row["task_id"] != task["id"]:
            continue
        result = row["result"]
        proof = result.get("verification_evidence")
        if not proof or proof["criterion_id"] != criterion:
            continue
        if (result["status"] == "error" and proof["exit_code"] not in (0, None)
                and not proof.get("legacy") and proof["task_revision"] == task["revision"]
                and proof["argv"] == command and proof["before"] == proof["after"] == snapshot):
            return row["seq"], result
        return None
    return None


def workspace_path(repo, value):
    path = Path(value)
    absolute = path if path.is_absolute() else repo / path
    try:
        resolved = absolute.resolve(strict=True)
        relative = resolved.relative_to(repo)
    except (OSError, RuntimeError, ValueError):
        return None
    if resolved != absolute or not resolved.is_file() or any(part.lower() == ".git" for part in relative.parts):
        return None
    return relative.as_posix()


def automatic_windows(repo, output):
    windows, anchors = [], []
    spans = sorted([*RUST_SPAN.finditer(output), *FORMAT_SPAN.finditer(output)],
                   key=lambda match: match.start())
    for match in spans:
        path = workspace_path(repo, match[1])
        line = int(match[2])
        if path is None or line > 1_000_000:
            continue
        anchors.append((path, line))
        if not any(path == name and first <= line <= last for name, first, last in windows):
            windows.append((path, max(1, line - 10), line + 16))
            if len(windows) == WINDOW_LIMIT:
                break
    return windows, anchors


def diagnostic_symbol(repo, output):
    for span in RUST_SPAN.finditer(output):
        path = workspace_path(repo, span[1])
        if path is None:
            continue
        function = RUST_FN.search(output[span.end():span.end() + 400])
        if function and function[1] == span[2]:
            module = Path(path).stem
            if re.fullmatch(r"[a-zA-Z_][a-zA-Z_0-9]*", module):
                return f"{module}::{function[2]}"
    return None


def read_stage(out, runner, status, actions, label):
    snapshot = status["report"]["workspace_snapshot"]
    task = status["task"]["id"]
    repo = out / "workspace"
    script = out / f"{label}.json"
    checkpoint.common.write_json(script, [*actions, {
        "action": "needs_input", "message": "Resume this patch from the recorded check results.",
    }])
    argv = [runner, "--workspace", repo, "--data-dir", out / "state", "resume", task, "--provider", "fake",
            "--profile", "baseline", "--fake-script", script, "--max-runs", "1",
            "--max-steps", str(WINDOW_LIMIT + 1), "--max-tools", str(WINDOW_LIMIT)]
    result = checkpoint.common.run(argv, repo, timeout=60)
    (out / f"{label}.log").write_text(result.stdout + result.stderr)
    actual = json.loads(checkpoint.common.status(runner, out))
    if (result.returncode != 1 or actual["outcome"] != "needs_input"
            or actual["task"]["id"] != task or actual["report"]["workspace_snapshot"] != snapshot
            or actual["current_missing_checks"] != status["current_missing_checks"]):
        raise RuntimeError("The read-only stage did not preserve the failure checkpoint.")
    rows = [json.loads(line) for line in checkpoint.common.status(runner, out, "--events").splitlines()]
    settled = [row for row in rows if row["kind"] == "tool_finished" and row["run_id"] == actual["run"]["id"]]
    if len(settled) != len(actions):
        raise RuntimeError("The read-only stage did not settle every planned call.")
    return actual, settled


def read_windows(out, runner, status, windows):
    actions = [checkpoint.tool("read_file", path=path, start_line=first, end_line=last)
               for path, first, last in windows]
    actual, reads = read_stage(out, runner, status, actions, "source-selection")
    observations = []
    for (path, _, _), row in zip(windows, reads, strict=True):
        result = row["result"]
        digest = result.get("file_read_sha256")
        if result["status"] != "ok" or digest != checkpoint.common.sha(out / "workspace" / path):
            raise RuntimeError(f"Missing current source evidence for {path}.")
        observations.append({"path": path, "seq": row["seq"], "sha256": digest,
                             "preview_bytes": len(result["output"].encode())})
    return actual, observations


def caller_window(repo, output, windows):
    for match in SEARCH_HIT.finditer(output):
        path = workspace_path(repo, match[1])
        line = int(match[2])
        if path is not None and not any(path == name for name, _, _ in windows):
            return path, max(1, line - 10), line + 16
    return None


def recover_diagnostic(out, runner, status, result):
    source = next((item for item in reversed(result["artifacts"]) if item["bytes"]), None)
    if source is None or source["bytes"] > 12 * 1024 or source["truncated"]:
        return status, result["output"], None
    artifact = checkpoint.tool("read_artifact", id=source["id"], start_line=1, end_line=300)
    status, (row,) = read_stage(out, runner, status, [artifact], "diagnostic-artifact")
    output = ARTIFACT_LINE.sub("", row["result"]["output"])
    if row["result"]["status"] != "ok" or sha256(output.encode()).hexdigest() != source["id"]:
        return status, result["output"], None
    return status, output, {
        "artifact_sha256": source["id"], "read_seq": row["seq"], "bytes": source["bytes"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "baseline", "runner"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    parser.add_argument("--provider", choices=checkpoint.common.SETTINGS)
    parser.add_argument("--mode", choices=("control", "manual", "auto"), required=True)
    parser.add_argument("--full-diagnostics", action="store_true")
    args = parser.parse_args()
    out, baseline, runner = (path.resolve() for path in (args.out, args.baseline, args.runner))
    quality_argv = [sys.executable, "-I", str(HERE / "migration.py"), "quality", "--case", str(out)]
    seeded = checkpoint.seed(out, baseline, runner, quality_patch=PATCH, skip_discovery_reads=True,
                             quality_argv=quality_argv if args.full_diagnostics else None)
    events = [json.loads(line) for line in checkpoint.common.status(runner, out, "--events").splitlines()]
    failure = current_failure(seeded, events, CRITERION)
    if failure is None:
        raise RuntimeError("The comparison requires a current failed quality proof.")
    seq, result = failure
    output, artifact = result["output"], None
    if args.full_diagnostics:
        seeded, output, artifact = recover_diagnostic(out, runner, seeded, result)
    repo = out / "workspace"
    automatic, anchors = automatic_windows(repo, output)
    query = None
    if args.full_diagnostics:
        if args.mode == "auto" and len(automatic) < WINDOW_LIMIT - 1:
            query = diagnostic_symbol(repo, output)
        search = [checkpoint.tool("search", query=query, path="crates")] if query else []
        seeded, results = read_stage(out, runner, seeded, search, "symbol-probe")
        if results and results[0]["result"]["status"] == "ok":
            window = caller_window(repo, results[0]["result"]["output"], automatic)
            if window:
                automatic.append(window)
    windows = {"control": (), "manual": MANUAL, "auto": automatic}[args.mode]
    ready, observations = read_windows(out, runner, seeded, windows)
    manifest = out / "manifest.json"
    budget = BUDGET.copy()
    model_tools = MODEL_TOOLS - int(args.full_diagnostics)
    budget[TOOL_LIMIT_INDEX] = str(model_tools)
    checkpoint.common.write_json(manifest, {
        **json.loads(manifest.read_text()), "mode": args.mode, "current_source_ranges": windows,
        "observed_diagnostic_positions": anchors, "diagnostic_event_seq": seq,
        "full_diagnostics": args.full_diagnostics, "diagnostic_symbol_query": query,
        "diagnostic_artifact": artifact,
        "read_receipts": observations, "snapshot_is_unchanged": True,
        "source_tools_reserved": WINDOW_LIMIT + int(args.full_diagnostics), "model_tools_allowed": model_tools,
    })
    if args.provider is None:
        return 0
    return checkpoint.resume_checkpoint(out, baseline, runner, args.provider, ready, PATCH,
                                        max_tokens=80_000, budget=budget,
                                        resume_input=(FIXTURE / "continuation.txt").read_text())


if __name__ == "__main__":
    sys.exit(main())
