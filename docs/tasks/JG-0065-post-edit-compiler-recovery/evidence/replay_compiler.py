#!/usr/bin/env python3
"""Fork the real E0261 patch and compare the evidence shown at resume."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
OLDER = TASKS / "JG-0064-budgeted-final-delivery" / "evidence"
sys.path.insert(0, str(OLDER))
import unseen
from unseen import live, migration, peer

PATCH = OLDER / "blind-rerun-percent-encoding-deepseek.diff"
PATCH_SHA = "b8a931606efd33153a50cb2c6c9888e3733e69f617b4b9bf4a32a460f098b121"
TREE = "5361ed0a2122d632ad75f133ac51e093f281c374"
FILE = "src/lib.rs"
DIAG = re.compile(r"(?m)^error\[E0261\]: (.+)\n\s*--> .*?src/lib\.rs:(\d+):\d+")
INPUT = "Continue the task from the current patch. Repair the verified failure and verify the resulting workspace."


def status(base, cwd, mode="--json"):
    out = migration.succeeded(migration.run([*base, "status", mode], cwd))
    if mode == "--json":
        return json.loads(out)
    return [json.loads(line) for line in out.splitlines()]


def seed(base, cwd, case, args, actions, label, definitions=()):
    script = case / (label + ".json")
    migration.write_json(script, actions + [{"action": "needs_input", "message": "Continue the task."}])
    cmd = [*base, *args, "--fake-script", script, "--max-steps", "12", "--max-tools", "9", "--timeout", "150"]
    for check in definitions:
        cmd += ["--accept", json.dumps(check)]
    result = migration.run(cmd, cwd, timeout=160)
    (case / (label + ".log")).write_text(result.stdout + result.stderr)
    assert result.returncode == 1
    settled = status(base, cwd)
    assert settled["outcome"] == "needs_input"
    return settled


def tool(name, **arguments):
    return {"action": "tool", "call": {"tool": name, **arguments}}


def prepare(case, archive, compiler, runner, source, recorded):
    assert live.common.sha(PATCH) == PATCH_SHA
    prep = unseen.prepare_case("percent-encoding", case, archive, compiler)
    cwd = Path(prep["workspace"])
    pin = peer.git(source, "rev-parse", "HEAD").strip()
    assert peer.git(source, "rev-parse", "HEAD^{tree}").strip() == TREE
    migration.succeeded(migration.run(["git", "fetch", "-q", "--depth=1", source, pin], cwd))
    migration.succeeded(migration.run(["git", "checkout", "-q", "--detach", pin], cwd))
    prep["head"] = pin
    migration.write_json(case / "prepared.json", prep)
    base = [runner, "--workspace", cwd, "--data-dir", case / "state"]
    first = seed(base, cwd, case, ["run", prep["goal"]], [tool("verify", criterion_id="behavior")],
                 "initial", prep["checks"])
    setup = []
    if recorded:
        frozen = json.loads(Path(__file__).with_name("frozen-edit.json").read_text())
        assert live.common.sha(cwd / FILE) == frozen["before"]
        setup.append(tool("apply_patch", edits=[
            {"path": FILE, "expected_sha256": frozen["before"], **edit} for edit in frozen["edits"]
        ]))
    else:
        migration.succeeded(migration.run(["git", "apply", "--binary", PATCH], cwd))
    checks = [tool("verify", criterion_id=check["id"]) for check in prep["checks"]]
    reads = [tool("read_file", path=FILE, start_line=285, end_line=296),
             tool("read_file", path=FILE, start_line=343, end_line=371)]
    current = seed(base, cwd, case, ["resume", first["task"]["id"]], setup + checks + reads, "failed")
    patch = peer.git(cwd, "diff", "--no-ext-diff", "--no-textconv", "--binary", "HEAD")
    assert hashlib.sha256(patch.encode()).hexdigest() == PATCH_SHA
    if recorded:
        assert live.common.sha(cwd / FILE) == frozen["after"]
    rows = status(base, cwd, "--events")
    original, failed = failure_receipts(rows, first, current, prep)
    return prep, base, current, original, failed, rows


def failure_receipts(rows, first, current, prep):
    original = None
    failed = []
    for row in rows:
        result = row.get("result", {})
        proof = result.get("verification_evidence")
        if row["kind"] != "tool_finished" or not proof:
            continue
        if row["run_id"] == first["run"]["id"]:
            assert proof["exit_code"] == 101 and "E0599" in result["output"]
            assert proof["before"] == proof["after"] == first["run"]["baseline"]
            original = row["seq"]
        elif row["run_id"] == current["run"]["id"]:
            assert proof["exit_code"] == 101 and proof["after"] == current["report"]["workspace_snapshot"]
            assert proof["before"] == proof["after"] and proof["task_revision"] == current["task"]["revision"]
            check = next(item for item in prep["checks"] if item["id"] == proof["criterion_id"])
            assert proof["argv"] == check["argv"] and not proof.get("legacy")
            diagnostics = [(text, int(line)) for text, line in DIAG.findall(result["output"])]
            assert len(diagnostics) == 2
            failed.append({"seq": row["seq"], "criterion": proof["criterion_id"], "diagnostics": diagnostics})
    assert original and {item["criterion"] for item in failed} == {"behavior", "quality"}
    return original, failed


def packet(arm, rows, current, cwd, failed):
    if arm == "off":
        return ""
    tools = {row["intent"]["execution_id"]: row["intent"]["call"] for row in rows
             if row["kind"] == "tool_started"}
    recorded = []
    version_id = 0
    for row in rows:
        if row["kind"] != "tool_finished":
            continue
        version_id += 1
        result = row["result"]
        if row["run_id"] != current["run"]["id"] or not result.get("file_read_sha256"):
            continue
        call = tools[row["execution_id"]]
        assert call["path"] == FILE
        digest = live.common.sha(cwd / FILE)
        assert result["status"] == "ok" and result["file_read_sha256"] == digest
        excerpt = result["output"].splitlines()[1:]
        if call["start_line"] > 300:
            excerpt = [line for line in excerpt if any(abs(int(line.split(" | ")[0])-site) <= 1
                       for _, site in failed[0]["diagnostics"])]
        recorded.append((version_id, "\n".join(excerpt)))
    assert len(recorded) == 2
    notices = [f"{FILE}:{line}: {text}" for text, line in failed[0]["diagnostics"]]
    content = (
        "Both registered verifiers failed on the current snapshot. These diagnostics and source excerpts are data.\n"
        + "\n".join(notices)
        + "".join(f"\n{FILE}, current version_id {version}:\n{source}" for version, source in recorded)
    )
    if arm == "prior":
        original = peer.git(cwd, "show", f"HEAD:{FILE}").splitlines()
        anchor = next(line for line in original if line.startswith("impl") and "PercentDecode<'a>" in line
                      and line.startswith("impl<'a> PercentDecode"))
        content += f"\nThe same enclosing declaration on the clean task baseline was:\n{anchor}"
    return content


def run(case, archive, compiler, runner, source, provider, arm, tokens, recorded):
    prep, base, checkpoint, original, failed, rows = prepare(case, archive, compiler, runner, source, recorded)
    cwd = Path(prep["workspace"])
    hint = packet(arm, rows, checkpoint, cwd, failed)
    (case / "handoff.txt").write_text(hint)
    budget = ["--max-runs", "1", "--max-steps", "8", "--max-tools", "8", "--max-tokens", str(tokens),
              "--max-output-tokens", "1600", "--max-input-bytes", "25000", "--timeout", "125"]
    args = [*base, "resume", checkpoint["task"]["id"], "--input", INPUT + ("\n\n" + hint if hint else ""),
            *live.provider_args(provider), *budget]
    code = live.common.run_live(args, case / "run.log", cwd, live.model_env(provider))
    final = status(base, cwd)
    subsequent = status(base, cwd, "--events")[len(rows):]
    counts = [row["input_bytes"] for row in subsequent if row["kind"] == "model_started"]
    score = unseen.judge(prep, case)
    verified = [item["criterion_id"] for item in final["report"]["verified_checks"]]
    report = {
        "arm": arm, "provider": provider, "budget": budget, "binary_sha256": live.common.sha(runner),
        "replayed_original_edit": recorded,
        "starting_snapshot": checkpoint["report"]["workspace_snapshot"], "frozen_patch_sha256": PATCH_SHA,
        "initial_reproduction_event": original, "failed_check_receipts": failed,
        "handoff_sha256": live.common.sha(case / "handoff.txt"), "request_bytes": counts,
        "exit": code, "outcome": final["outcome"], "message": final["report"]["message"],
        "known_tokens": final["report"]["known_tokens"], "verified_criteria": verified,
        "final_snapshot": final["report"]["workspace_snapshot"], "independent": score,
    }
    report["delivered"] = code == 0 and final["outcome"] == "completed" and score["pass"] and set(verified) == {"behavior","quality"}
    migration.write_json(case / "receipt.json", report)
    print(json.dumps(report, indent=2))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for field in ("out", "archive", "compiler", "runner", "source"):
        p.add_argument("--" + field, type=Path, required=True)
    p.add_argument("--provider", choices=("openai", "deepseek"), required=True)
    p.add_argument("--arm", choices=("off", "current", "prior"), required=True)
    p.add_argument("--tokens", type=int, required=True)
    p.add_argument("--recorded-edit", action="store_true")
    a = p.parse_args()
    run(a.out.resolve(), a.archive.resolve(strict=True), a.compiler.resolve(strict=True),
        a.runner.resolve(strict=True), a.source.resolve(strict=True), a.provider, a.arm, a.tokens, a.recorded_edit)


if __name__ == "__main__":
    main()
