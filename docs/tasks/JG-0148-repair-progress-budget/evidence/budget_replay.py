#!/usr/bin/env python3
"""Run a real edit and failed checks with controlled, simulated model usage."""

import argparse
import hashlib
from http.server import HTTPServer
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import subprocess
import sys
from threading import Thread

source = Path(__file__).resolve().parents[2] / "JG-0145-review-continuation-budget/evidence/replay.py"
spec = spec_from_file_location("review_replay", source)
review_replay = module_from_spec(spec)
spec.loader.exec_module(review_replay)

INITIAL = "fn answer() -> u8 { 1 + 1 }\n"
LIMIT = 18000


def call(name, call_id, **arguments):
    return dict(type="function_call", status="completed", name=name, call_id=call_id,
                arguments=json.dumps(arguments))


def trial(binary, root, steps, allowance, replacement):
    work = root / "work"
    work.mkdir(parents=True)
    target = work / "logic.rs"
    target.write_text(INITIAL)
    subprocess.run(["git", "init", "-q"], cwd=work, check=True)
    subprocess.run(["git", "add", "logic.rs"], cwd=work, check=True)
    subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
                    "-c", "core.hooksPath=/dev/null", "commit", "-qm", "fixture"], cwd=work, check=True)
    verifier = root / "verify.py"
    verifier.write_text("from pathlib import Path\n"
                        "expression = Path('logic.rs').read_text().split('{')[1].split('}')[0]\n"
                        "value = sum(map(int, expression.split('+')))\n"
                        "assert value == 4, f'expected 4, observed {value}'\n")
    checks = [dict(id="guard", requirement="Keep the guard passing.", argv=[sys.executable, "-c", "pass"]),
              dict(id="edge", requirement="The example returns 4.", argv=[sys.executable, str(verifier)])]
    make = [item for check in checks for item in ("--accept", json.dumps(check))]
    cli = [binary, "--workspace", work, "--data-dir", root / "state"]
    env = {key: value for key, value in os.environ.items() if not key.endswith("_API_KEY")}
    env["JG148_REPLAY_KEY"] = "loopback"
    with HTTPServer(("127.0.0.1", 0), review_replay.Handler) as server:
        server.requests = []
        server.replies = [
            ([call("read_file", "initial-source", path="logic.rs", start_line=1, end_line=1),
              call("verify", "initial-guard", criterion_id="guard"), call("verify", "initial-edge", criterion_id="edge")],
             dict(input_tokens=170, output_tokens=50)),
            ([call("apply_patch", "replacement", edits=[dict(path="logic.rs", expected_sha256=hashlib.sha256(INITIAL.encode()).hexdigest(),
                                             old=INITIAL.strip(), new=f"fn answer() -> u8 {{ {replacement} }}")]),
              call("verify", "replacement-guard", criterion_id="guard"), call("verify", "replacement-edge", criterion_id="edge")],
             dict(input_tokens=LIMIT - allowance - 50, output_tokens=50)),
            ([call("request_input", "capture", message="Captured the repair request.")], dict(input_tokens=170, output_tokens=30)),
        ]
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            flags = ["--provider", "openai", "--protocol", "responses", "--model", "fixture", "--profile", "baseline",
                     "--endpoint", f"http://127.0.0.1:{server.server_port}/responses", "--api-key-env", "JG148_REPLAY_KEY",
                     "--max-runs", "1", "--max-tokens", str(LIMIT), "--max-output-tokens", "2100"]
            for label, command in (("seed", ["run", "Fix the boundary in `logic.rs`.", *make, "--max-steps", "1"]),
                                   ("repair", ["resume", "--max-steps", str(steps)])):
                with (root / f"{label}.log").open("x") as log:
                    result = subprocess.run([*cli, *command, *flags], env=env, cwd=work, stdout=log,
                                            stderr=subprocess.STDOUT, timeout=35)
                assert result.returncode == 1, (root / f"{label}.log").read_text()
        finally:
            server.shutdown()
            thread.join()
    rows = [json.loads(line) for line in subprocess.check_output([*cli, "status", "--events"], cwd=work, env=env).splitlines()]
    started = [row for row in rows if row["run_id"] == rows[-1]["run_id"]]
    prompt = server.requests[-1][1]["input"]
    facts = [json.loads(item["content"]) for item in prompt if str(item.get("content", "")).startswith("{")]
    progress = next((row["repair_progress"] for row in facts if "repair_progress" in row), None)
    source = next((row["source_view"][0] for row in facts if row.get("source_view")), None)
    report = json.loads(subprocess.check_output([*cli, "status", "--json"], cwd=work, env=env))["report"]
    assert target.read_text() == f"fn answer() -> u8 {{ {replacement} }}\n"
    return dict(request_bytes=[size for size, _ in server.requests[1:]],
                reservations=[row["token_reservation"] for row in started if row["kind"] == "model_started"],
                calls=[row["intent"]["call"]["tool"] for row in started if row["kind"] == "tool_started"],
                known_tokens=report["known_tokens"], max_steps=steps, local_token_cap=LIMIT,
                outcome=report["outcome"], message=report["message"], missing=report["missing_criteria"],
                repair_progress=progress, source=source,
                trace="Trace the concrete failing input" in json.dumps(prompt))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    cases = dict(available=(2, 12000, 2), changed_assertion=(2, 12000, 3), step_limit=(1, 12000, 2),
                 token_limit=(2, 300, 2))
    result = {name: trial(args.binary, args.out / name, *setting) for name, setting in cases.items()}
    print(json.dumps(result, indent=2), flush=True)
    for name in ("available", "changed_assertion"):
        row = result[name]
        assert len(row["request_bytes"]) == 2 and row["outcome"] == "needs_input", row
        assert row["calls"] == ["apply_patch", "verify", "verify", "read_file"], row
        same = name == "available"
        assert row["repair_progress"]["assertion_unchanged"] == same and row["trace"] == same, row
        assert str(cases[name][-1]) + " }" in row["source"]["source"], row
    for name in ("step_limit", "token_limit"):
        row = result[name]
        assert len(row["request_bytes"]) == 1 and row["outcome"] == "budget_exhausted", row
        assert row["missing"] == ["edge"], row
    assert "Model request limit" in result["step_limit"]["message"]
    assert "Token budget has 300 remaining" in result["token_limit"]["message"]


if __name__ == "__main__":
    main()
