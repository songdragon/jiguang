"""Rehearse strict Clippy recovery on the archived GLM C2 patch through the CLI."""

import argparse
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import subprocess
from threading import Thread

import phase_c as phase
import phase_c_judge as judge
from offline_c2_wire import MODELS, recorded_reply
from phase_a import digest
from phase_c_solution import FROZEN_SHA256, load_freeze
from shared import read_json, write_json

QUERY = "crates/jiguang-cli/src/inspection.rs"
CALLER = "crates/jiguang-cli/src/commands.rs"
LINT = "strict-clippy"
LINT_ARGV = ["cargo", "clippy", "--workspace", "--all-targets", "--offline", "--locked", "--", "-D", "warnings"]
ARCHIVED_SHA = "9032dfcd5a026a6023d0c126e50a2c6b2cb55effe119908bd79061ca5c7e354d"
DEFINITION = """pub(crate) async fn status(
    store: &SqliteStore,
    workspace: &Workspace,
    id: String,
    events: bool,
    after: u64,
    json: bool,
    budget_json: bool,
    work: &WorkControl,
) -> Result<(), String> {"""
OPTIONS = """pub(crate) struct StatusOptions {
    pub(crate) events: bool,
    pub(crate) after: u64,
    pub(crate) json: bool,
    pub(crate) budget_json: bool,
}

pub(crate) async fn status(
    store: &SqliteStore,
    workspace: &Workspace,
    id: String,
    options: StatusOptions,
    work: &WorkControl,
) -> Result<(), String> {
    let StatusOptions {
        events,
        after,
        json,
        budget_json,
    } = options;"""
CALL = """            inspection::status(
                &store,
                &workspace,
                id,
                events,
                after,
                json,
                budget_json,
                work,
            )"""
OPTIONS_CALL = """            inspection::status(
                &store,
                &workspace,
                id,
                inspection::StatusOptions {
                    events,
                    after,
                    json,
                    budget_json,
                },
                work,
            )"""


def repair_request(request):
    (tool,) = request["tools"]
    assert tool["name"] == "edit_file", [entry["name"] for entry in request["tools"]]
    assert set(tool["input_schema"]["properties"]["path"]["enum"]) == {QUERY, CALLER}
    payloads = (json.loads(block["text"]) for turn in request["messages"] for block in turn["content"]
                if block.get("text", "").startswith("{"))
    evidence, = (payload for payload in payloads if payload.get("caller_observation"))
    assert "too many arguments (8/7)" in evidence["untrusted_diagnostic"]
    assert evidence["path"] == QUERY and evidence["caller_observation"]["path"] == CALLER
    edits = (
        (QUERY, evidence["source_observation"], DEFINITION, OPTIONS),
        (CALLER, evidence["caller_observation"], CALL, OPTIONS_CALL),
    )
    return [{"type": "tool_use", "name": "edit_file", "id": f"quality-edit-{index}", "input": {
        "path": path, "version_id": seen["version_id"], "edits": [{"old": before, "new": after}],
    }} for index, (path, seen, before, after) in enumerate(edits, 1)]


def resume_with_fixture(cli, env):
    responses_sent = 0
    failures = []
    binding = MODELS["deepseek-flash"]

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            nonlocal responses_sent
            try:
                assert self.path == "/messages"
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                assert request["model"] == binding.model and request["stream"] is True
                responses_sent += 1
                if responses_sent == 1:
                    blocks = repair_request(request)
                else:
                    assert responses_sent == 2
                    finish = {"outcome": "finish", "message": "Preserved C2 behavior and passed strict Clippy."}
                    blocks = [{"type": "text", "text": json.dumps(finish)}]
                usage = {"input_tokens": 500, "output_tokens": 50}
                response = recorded_reply(binding, blocks, responses_sent, usage, False)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(response)))
                self.end_headers()
                self.wfile.write(response)
            except Exception as error:
                failures.append(error)
                self.send_error(500)

        def log_message(self, _format, *args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        service = Thread(target=server.serve_forever, daemon=True)
        service.start()
        endpoint = f"http://127.0.0.1:{server.server_port}/messages"
        env["JIGUANG_QUALITY_REPLAY_KEY"] = "fixture"
        try:
            resume = cli("resume", [
                "resume", "--provider", "deepseek", "--protocol", "messages", "--model", binding.model,
                "--profile", "deepseek-flash-messages-v19", "--endpoint", endpoint,
                "--api-key-env", "JIGUANG_QUALITY_REPLAY_KEY", "--request-timeout", "10", "--max-steps", "8",
            ], checked=False)
            if failures:
                raise failures[0]
            assert resume.returncode == 0, resume.stderr.decode(errors="replace")[-1600:]
        finally:
            server.shutdown()
            service.join()
    assert responses_sent == 2
    return binding.model, responses_sent


def record_failing_check(cli, trial, reference, paths):
    repo = trial / "repo"
    contract = {
        "goal": f"Preserve the C2 budget export and fix registered strict Clippy in `{QUERY}` and `{CALLER}`.",
        "acceptance_criteria": [{"id": LINT, "requirement": "Pass strict workspace Clippy.", "argv": LINT_ARGV}],
    }
    write_json(trial / "task.json", contract)
    seed = []
    for name in paths:
        path = repo / name
        seed.append({"action": "tool", "call": {
            "tool": "write_file", "path": name, "contents": (reference / name).read_text(),
            "expected_sha256": digest(path.read_bytes()) if path.exists() else None,
        }})
    call_line, = (number for number, line in enumerate((reference / CALLER).read_text().splitlines(), 1)
                  if "inspection::status(" in line)
    seed.extend([
        {"action": "tool", "call": {"tool": "read_file", "path": CALLER,
                                    "start_line": call_line - 12, "end_line": call_line + 12}},
        {"action": "tool", "call": {"tool": "verify", "criterion_id": LINT}},
        {"action": "needs_input", "message": "Pause on the recorded quality failure."},
    ])
    write_json(trial / "seed.json", seed)
    opening = cli("seed", ["run", "--task-file", str(trial / "task.json"), "--fake-script", str(trial / "seed.json")],
                  checked=False)
    assert opening.returncode == 1
    assert all((repo / name).read_bytes() == (reference / name).read_bytes() for name in paths)
    started = json.loads(cli("seed-status", ["status", "--json"]).stdout)["report"]
    assert started["outcome"] == "needs_input"
    assert started["missing_checks"] == [{"criterion_id": LINT, "reason": "failed"}]
    return started


def run(freeze_path, historical_patch, cli_binary, output):
    expected = load_freeze(freeze_path)
    setup = judge.setup_from(expected)
    if output.parent != setup["private_root"].resolve() or output.exists():
        raise ValueError("Choose a new directory directly below the frozen private root.")
    archived = historical_patch.read_bytes()
    if digest(archived) != ARCHIVED_SHA:
        raise ValueError("Archived GLM C2 patch hash differs.")

    source = Path(expected["cases"]["C2"]["source"])
    reference = output / "reference"
    judge.checkout(source, reference / "repo")
    assert judge.validate_patch("C2", reference / "repo", archived) is None
    cargo = setup["toolchain"] / "bin" / "cargo"
    status = judge.run_bound(reference, [str(cargo), "fmt", "--all"], "normalize",
                             phase.environment(reference, setup), 90)
    assert status == 0
    reference_repo = reference / "repo"
    normalized = judge.capture_patch(reference_repo, "C2")
    paths = judge.git(reference_repo, "diff", "--cached", "--name-only").decode().splitlines()

    trial = output / "trial"
    repo = trial / "repo"
    judge.checkout(source, repo)
    env = phase.environment(trial, setup)
    args = [*phase.sandbox(trial, cli_binary, setup),
            "--workspace", str(repo), "--data-dir", str(trial / "state")]

    def cli(label, options, *, checked=True):
        result = subprocess.run([*args, *options], cwd=repo, env=env, capture_output=True, timeout=240)
        (trial / f"{label}.stdout").write_bytes(result.stdout)
        (trial / f"{label}.stderr").write_bytes(result.stderr)
        if checked and result.returncode != 0:
            raise RuntimeError(f"{label} failed: {result.stderr.decode(errors='replace')[-900:]}")
        return result

    started = record_failing_check(cli, trial, reference_repo, paths)
    print("Archived refactor reproduced the registered Clippy failure.", flush=True)
    model, responses_sent = resume_with_fixture(cli, env)

    terminal = json.loads(cli("final-status", ["status", "--json"]).stdout)["report"]
    assert terminal["outcome"] == "completed"
    check, = terminal["verified_checks"]
    assert check["criterion_id"] == LINT and check["evidence"]["exit_code"] == 0
    assert check["evidence"]["after"] == terminal["workspace_snapshot"]
    assert check["evidence"]["after"] != started["workspace_snapshot"]
    changes = judge.capture_patch(repo, "C2")
    final_paths = judge.git(repo, "diff", "--cached", "--name-only").decode().splitlines()
    assert final_paths == paths
    assert {name for name in paths if (repo / name).read_bytes() != (reference_repo / name).read_bytes()} == {QUERY, CALLER}
    (trial / "repaired.patch").write_bytes(changes)
    print(f"Current CLI completed after {responses_sent} local model replies and a fresh Clippy receipt.", flush=True)
    grade = judge.grade("C2", expected, output / "independent", changes)
    score = grade["checks"]
    behaviors = score.pop("hidden_behavior")
    assert grade["passed"] and len(behaviors) == 11 and all(behaviors.values()), grade
    write_json(output / "summary.json", {
        "freeze_sha256": FROZEN_SHA256, "archived_patch_sha256": ARCHIVED_SHA,
        "normalized_patch_sha256": digest(normalized),
        "repaired_patch_sha256": digest(changes), "cli_sha256": digest(cli_binary.read_bytes()),
        "model_binding": model, "remote_model_requests": 0,
        "local_requests_after_resume": responses_sent, "final_outcome": terminal["outcome"],
        "original_registered_check_status": started["missing_checks"][0]["reason"],
        "edited_after_resume": [QUERY, CALLER], "strict_clippy_exit": check["evidence"]["exit_code"],
        "receipt_matches_final_snapshot": True, "independent": {**grade, "behavior_passes": len(behaviors)},
    })
    print(json.dumps(read_json(output / "summary.json"), ensure_ascii=False))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "archive-patch", "binary", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    run(args.freeze.resolve(strict=True), args.archive_patch.resolve(strict=True),
        args.binary.resolve(strict=True), args.output.resolve())


if __name__ == "__main__":
    main()
