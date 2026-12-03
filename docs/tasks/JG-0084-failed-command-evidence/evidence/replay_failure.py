#!/usr/bin/env python3
"""Replay the same real GPT regression with an optional official model request."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys
from threading import Thread

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TASKS = HERE.parents[1]
PREVIOUS = TASKS / "JG-0083-backtrace-call-sites" / "evidence"
spec = spec_from_file_location("previous_replay", PREVIOUS / "compare_requests.py")
previous = module_from_spec(spec)
spec.loader.exec_module(previous)
from replay import BENCH, prepare, regression, turn

BUDGET = 9536


def prepare_case(binary: Path, case: Path) -> list:
    prepare("events", case)
    workspace = case / "workspace"
    patch = PREVIOUS / "openai-events-resume.diff"
    subprocess.run(["git", "apply", patch], cwd=workspace, check=True)
    checks = json.loads((case / "criteria.json").read_text())
    registered = regression("events", case)
    registered["argv"] = [sys.executable, "-I", str(HERE / "verify_fixture.py"), "--case", str(case)]
    checks.append(registered)
    path = registered["after_write"]
    source = (workspace / path).read_text()
    (workspace / path).unlink()
    script = case / "seed.json"
    script.write_text(json.dumps([
        turn("write_file", path=path, contents=source, expected_sha256=None),
        {"action": "needs_input", "message": "The previous candidate regression still fails."},
    ]))
    prefix = [binary, "--workspace", workspace, "--data-dir", case / "state"]
    accept = [arg for check in checks for arg in ("--accept", json.dumps(check))]
    with (case / "seed.log").open("x") as log:
        seeded = subprocess.run([*prefix, "run", (case / "task.txt").read_text(), *accept,
                                 "--fake-script", script], cwd=workspace,
                                stdout=log, stderr=subprocess.STDOUT, timeout=240)
    assert seeded.returncode == 1
    failed = next(event["result"] for event in previous.event_rows(prefix)
                  if event.get("result", {}).get("verification_evidence", {}).get("criterion_id") == "regression")
    assert failed["verification_evidence"]["exit_code"] == 101
    assert "event_pages.rs:125:18" in failed["output"]
    assert "Expected a JSON argv array" in failed["output"]
    return prefix


def resume(prefix: list, case: Path, extra: list, environment: dict) -> int:
    with (case / "resume.log").open("x") as log:
        result = subprocess.run([*prefix, "resume", "--provider", "openai", "--model", "gpt-6.2-sol",
                                 "--profile", "openai-responses-v2", "--max-tokens", str(BUDGET),
                                 "--max-runs", "1", "--max-steps", "4", "--max-tools", "16",
                                 "--max-output-tokens", "6000", "--request-timeout", "85", *extra],
                                cwd=case / "workspace", env=environment, stdout=log,
                                stderr=subprocess.STDOUT, timeout=240)
    return result.returncode


def capture(binary: Path, case: Path) -> dict:
    prefix = prepare_case(binary, case)
    server, requests = previous.responses_fixture()
    thread = Thread(target=server.serve_forever)
    thread.start()
    try:
        endpoint = f"http://127.0.0.1:{server.server_port}/responses"
        resume(prefix, case, ["--endpoint", endpoint, "--api-key-env", "JIGUANG_LOCAL_KEY"],
               {**os.environ, "JIGUANG_LOCAL_KEY": "fixture-only"})
    finally:
        server.shutdown()
        thread.join()
        server.server_close()
    assert len(requests) == 1, (case / "resume.log").read_text()
    raw, = requests
    (case / "request.json").write_bytes(raw)
    request = json.loads(raw)
    text = "\n".join(row["content"] for row in request["input"] if isinstance(row.get("content"), str))
    assert [tool["name"] for tool in request["tools"]] == ["edit_file"]
    assert "let ledger = events(&workspace" in text and "This workspace has no tasks" in text
    return {"request_bytes": len(raw), "max_output_tokens": request["max_output_tokens"],
            "startup_parser_error": "Expected a JSON argv array" in text}


def official(binary: Path, case: Path) -> dict:
    prefix = prepare_case(binary, case)
    exit_code = resume(prefix, case, ["--allow-command", '["cargo","fmt","--all"]'], os.environ)
    with (case / "judge.log").open("x") as log:
        judge = subprocess.run([sys.executable, str(BENCH / "grade.py"), "judge", "--case", case],
                               stdout=log, stderr=subprocess.STDOUT, timeout=840)
    assert judge.returncode in (0, 1)
    status = json.loads(subprocess.check_output([*prefix, "status", "--json"], timeout=15))
    run_id = status["run"]["id"]
    requests = []
    actions = []
    for row in previous.event_rows(prefix):
        if row["run_id"] != run_id:
            continue
        if row["kind"] == "model_started":
            requests.append({key: row[key] for key in ("seq", "input_bytes", "token_reservation")})
        if row["kind"] == "model_finished":
            requests[-1].update(usage=row["usage"], error=row["error"])
        if row["kind"] == "tool_started":
            actions.append({"seq": row["seq"], "tool": row["intent"]["call"]["tool"]})
    return {"binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(), "budget": BUDGET,
            "exit_code": exit_code, "requests": requests, "actions": actions, "report": status["report"],
            "independent_grade": json.loads((case / "grade.json").read_text())}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--control", type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--official", action="store_true")
    args = parser.parse_args()
    if args.official:
        if not os.environ.get("OPENAI_API_KEY"):
            parser.error("Set OPENAI_API_KEY for the optional official run.")
        result = official(args.candidate.resolve(), args.out.resolve())
    else:
        if not args.control:
            parser.error("Provide both pinned builds for offline capture.")
        root = args.out.resolve()
        root.mkdir(mode=0o700)
        with ThreadPoolExecutor() as pool:
            left = pool.submit(capture, args.control.resolve(), root / "left")
            right = pool.submit(capture, args.candidate.resolve(), root / "rght")
            result = {"budget": BUDGET, "left": left.result(), "right": right.result()}
        assert not result["left"]["startup_parser_error"], result
        assert result["right"]["startup_parser_error"], result
    print(json.dumps(result, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
