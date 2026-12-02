#!/usr/bin/env python3
"""Run or summarize one paired context and discovery evaluation."""

import argparse
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0064-budgeted-final-delivery" / "evidence"))
import unseen


def summarize(case):
    receipt = json.loads((case / "receipt.json").read_text())
    database, = (case / "state").glob("*/tasks.sqlite3")
    # A settled WAL database can still need to create its shared-memory sidecar.
    with closing(sqlite3.connect(database.as_uri() + "?mode=rw", uri=True)) as connection:
        connection.execute("PRAGMA query_only = ON")
        events = [
            json.loads(envelope) for (envelope,) in
            connection.execute("SELECT envelope FROM events ORDER BY seq")
        ]
    run, = [event["run"] for event in events if event["kind"] == "run_started"]
    input_tokens = output_tokens = 0
    request_bytes = []
    intents = {}
    root_listings = []
    verified = []
    first_write = None
    for event in events:
        kind = event["kind"]
        if kind == "model_started":
            request_bytes.append(event["input_bytes"])
        elif kind == "model_finished" and event.get("usage"):
            input_tokens += event["usage"].get("input_tokens") or 0
            output_tokens += event["usage"].get("output_tokens") or 0
        elif kind == "tool_started":
            intent = event["intent"]
            intents[intent["execution_id"]] = intent
        elif kind == "tool_finished":
            result = event["result"]
            intent = intents[event["execution_id"]]
            call = intent["call"]
            tokens = input_tokens + output_tokens
            if call["tool"] == "list_files" and call.get("path") in ("", "."):
                root_listings.append({
                    "seq": event["seq"], "path": call["path"], "status": result["status"],
                })
            if first_write is None and result["status"] == "ok" and isinstance(intent["effect"], dict):
                if any(change["before"] != change["after"] for change in intent["effect"].get("files", [])):
                    first_write = {"seq": event["seq"], "known_tokens": tokens}
            proof = result.get("verification_evidence")
            if proof and proof["after"] == proof["before"]:
                verified.append({
                    "seq": event["seq"], "id": proof["criterion_id"],
                    "exit": proof["exit_code"], "known_tokens": tokens,
                })
    assert receipt["known_tokens"] == input_tokens + output_tokens
    return {
        **receipt, "model": run["model"]["model"], "profile": run["profile"],
        "thinking": run["model"].get("thinking"), "input_bytes_cap": run["budget"]["input_bytes"],
        "input_tokens": input_tokens, "output_tokens": output_tokens,
        "model_requests": len(request_bytes), "largest_request_bytes": max(request_bytes),
        "first_write": first_write, "verification_checks": verified, "root_listings": root_listings,
    }


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    actions = cli.add_subparsers(dest="action", required=True)
    live = actions.add_parser("run")
    live.add_argument("case", type=Path)
    live.add_argument("archive", type=Path)
    live.add_argument("upstream_rustc", type=Path)
    live.add_argument("runner", type=Path)
    live.add_argument("project", choices=unseen.CHALLENGES)
    live.add_argument("provider", choices=("openai", "deepseek"))
    live.add_argument("input_bytes", choices=("16000", "96000"))
    report = actions.add_parser("summarize")
    report.add_argument("cases", nargs="+", type=Path)
    args = cli.parse_args()
    if args.action == "summarize":
        print(json.dumps({case.name: summarize(case.resolve()) for case in args.cases}, indent=2))
        return

    case = args.case.resolve()
    prepared = unseen.prepare_case(
        args.project, case, args.archive.resolve(),
        args.upstream_rustc.resolve() if args.project == "percent-encoding" else None,
    )
    budget = unseen.BUDGET.copy()
    budget[budget.index("--max-input-bytes") + 1] = args.input_bytes
    unseen.run(prepared, case, args.runner.resolve(), args.provider, budget=budget)


if __name__ == "__main__":
    main()
