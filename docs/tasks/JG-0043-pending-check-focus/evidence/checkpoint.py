#!/usr/bin/env python3
"""Resume the same real partial patch, with one failing registered check."""

import argparse
import json
import os
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "JG-0040-long-self-development-evaluation" / "evidence"))
import benchmark as common


BUDGET = [
    "--max-steps", "18", "--max-tools", "28",
    "--max-output-tokens", "4500", "--max-input-bytes", "115000",
    "--request-timeout", "75", "--timeout", "220", "--max-runs", "1",
]
READS = (
    ("crates/jiguang-cli/src/main.rs", 1, 200),
    ("crates/jiguang-cli/src/commands.rs", 1, 235),
    ("crates/jiguang-cli/src/inspection.rs", 1, 155),
    ("crates/jiguang-cli/src/render.rs", 1, 270),
    ("crates/jiguang-core/src/completion.rs", 1, 180),
    ("crates/jiguang-cli/tests/completion_contract.rs", 1, 200),
)
SOURCE_SAMPLES = {"declaration": (45, 83), "earlier-lines": (1, 39)}


def tool(name, **arguments):
    return {"action": "tool", "call": {"tool": name, **arguments}}


def frozen_edits(repo, patch, *, changed_paths=None):
    apply = ["git", "apply", "--unidiff-zero", str(patch)]
    common.succeeded(common.run(apply, repo))
    try:
        paths = common.scope(repo, common.PIN) if changed_paths is None else changed_paths(repo)
        final_text = {path: (repo / path).read_text() for path in paths}
    finally:
        common.succeeded(common.run([*apply, "--reverse"], repo))
    return [tool("write_file", path=path, contents=text,
                 expected_sha256=common.sha(repo / path) if (repo / path).is_file() else None)
            for path, text in final_text.items()]


def seed(out, baseline, runner, *, argument_diagnostics=False, source_sample=None, quality_patch=None,
         failed_check_attempts=1, current_sources=(), skip_discovery_reads=False, quality_argv=None):
    common.prepare(out, baseline, argument_diagnostics=argument_diagnostics)
    repo, state = out / "workspace", out / "state"
    criteria = []
    for name, requirement in common.CHECKS.items():
        argv = quality_argv if name == "quality" else None
        if argv is None:
            argv = common.verify_command(out, baseline, name, argument_diagnostics=argument_diagnostics)
        criteria.extend(["--accept", json.dumps(dict(
            id=name, requirement=requirement, argv=argv,
        ))])
    actions = [tool("verify", criterion_id="behavior")]
    if not skip_discovery_reads:
        actions.extend(tool("read_file", path=path, start_line=start, end_line=end)
                       for path, start, end in READS)
    patch = quality_patch or HERE / "frozen-status.diff"
    actions.extend(frozen_edits(repo, patch))
    pending = "quality" if quality_patch else "compatibility"
    ready = [name for name in common.CHECKS if name != pending]
    actions.extend(tool("verify", criterion_id=name) for name in ready)
    actions.extend(tool("verify", criterion_id=pending) for _ in range(failed_check_attempts))
    metadata = {}
    if failed_check_attempts > 1:
        metadata["seeded_failed_check_attempts"] = failed_check_attempts
    if source_sample is not None:
        start, end = SOURCE_SAMPLES[source_sample]
        path = "crates/jiguang-cli/src/main.rs"
        actions.append(tool("read_file", path=path, start_line=start, end_line=end))
        metadata["current_source_sample"] = {"name": source_sample, "path": path, "lines": [start, end]}
    if current_sources:
        actions.extend(tool("read_file", path=path, start_line=start, end_line=end)
                       for path, start, end in current_sources)
        metadata["current_source_ranges"] = list(current_sources)
    if skip_discovery_reads:
        metadata["seeded_discovery_reads"] = False
    if metadata:
        manifest_path = out / "manifest.json"
        common.write_json(manifest_path, {**json.loads(manifest_path.read_text()), **metadata})
    actions.append({"action": "needs_input", "message": "Resume this patch from the recorded check results."})
    script = out / "seed.json"
    common.write_json(script, actions)
    command = [runner, "--workspace", repo, "--data-dir", state, "run", (common.HERE / "task.md").read_text(),
               *criteria, "--fake-script", script, "--max-steps", "30", "--timeout", "360"]
    result = common.run(command, repo, timeout=380)
    (out / "seed.log").write_text(result.stdout + result.stderr)
    assert result.returncode == 1, result.returncode
    checkpoint = json.loads(common.status(runner, out))
    assert checkpoint["outcome"] == "needs_input", checkpoint["outcome"]
    assert checkpoint["current_missing_checks"] == [{"criterion_id": pending, "reason": "failed"}]
    assert set(proof["criterion_id"] for proof in checkpoint["report"]["verified_checks"]) == set(ready)
    common.write_json(out / "checkpoint.json", checkpoint)
    return checkpoint


def source_range(value):
    try:
        path, start, end = value.rsplit(":", 2)
        start, end = int(start), int(end)
    except ValueError as error:
        raise argparse.ArgumentTypeError("Use PATH:FIRST:LAST.") from error
    if not path or not 1 <= start <= end:
        raise argparse.ArgumentTypeError("Supply a path and a positive ordered range.")
    return path, start, end


def resume_checkpoint(out, baseline, runner, provider, checkpoint, patch, *,
                      max_tokens, budget=BUDGET, thinking=None, resume_input=None):
    model, profile, *protocol = common.SETTINGS[provider]
    if thinking is not None:
        protocol[protocol.index("--thinking") + 1] = thinking
    task = checkpoint["task"]["id"]
    resume = [runner, "--workspace", out / "workspace", "--data-dir", out / "state",
              "resume", task, "--provider", provider, "--model", model, "--profile", profile,
              *protocol, *budget, "--max-tokens", str(max_tokens)]
    if resume_input is not None:
        resume.extend(["--input", resume_input])
    env = common.local_env()
    env["HOME"] = os.environ["HOME"]
    credential = common.KEYS[provider]
    env[credential] = os.environ[credential]
    common.write_json(out / "runner.json", dict(
        binary_sha256=common.sha(runner), provider=provider, model=model, profile=profile,
        task_id=task, options=[str(item) for item in resume],
    ))
    started = time.monotonic()
    exit_code = common.run_live(resume, out / "run.log", out / "workspace", env)
    result = common.collect_trace(out, runner, exit_code, task, None)
    result.update(seconds=round(time.monotonic() - started, 3),
                  checkpoint_snapshot=checkpoint["report"]["workspace_snapshot"],
                  frozen_patch_sha256=common.sha(patch))
    return common.score_trial(out, baseline, result, False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--runner", required=True, type=Path)
    parser.add_argument("--provider", choices=common.SETTINGS, required=True)
    parser.add_argument("--argument-diagnostics", action="store_true")
    parser.add_argument("--max-tokens", type=int, default=45_000)
    parser.add_argument("--resume-input-file", type=Path, help="Read optional guidance for the live Run.")
    parser.add_argument("--thinking", choices=("enabled", "disabled"))
    parser.add_argument("--source-sample", choices=SOURCE_SAMPLES)
    parser.add_argument("--current-source", action="append", type=source_range, default=[])
    parser.add_argument("--skip-discovery-reads", action="store_true")
    parser.add_argument("--quality-patch", type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("--failed-check-attempts", type=int, choices=(1, 2, 3), default=1)
    args = parser.parse_args()
    if args.thinking is not None and args.provider != "deepseek":
        parser.error("--thinking requires the DeepSeek Messages provider")
    out, baseline, runner = [path.resolve() for path in (args.out, args.baseline, args.runner)]
    checkpoint = seed(out, baseline, runner, argument_diagnostics=args.argument_diagnostics,
                      source_sample=args.source_sample, quality_patch=args.quality_patch,
                      failed_check_attempts=args.failed_check_attempts, current_sources=args.current_source,
                      skip_discovery_reads=args.skip_discovery_reads)
    return resume_checkpoint(out, baseline, runner, args.provider, checkpoint,
                             args.quality_patch or HERE / "frozen-status.diff",
                             max_tokens=args.max_tokens, thinking=args.thinking,
                             resume_input=args.resume_input_file.read_text() if args.resume_input_file else None)


if __name__ == "__main__":
    sys.exit(main())
