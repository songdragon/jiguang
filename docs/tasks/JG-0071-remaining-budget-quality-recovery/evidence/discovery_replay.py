#!/usr/bin/env python3
"""Reconstruct settled first-write requests and compare discovery history windows."""
import argparse
from itertools import groupby
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "JG-0067-prewrite-context-replay" / "evidence"))
from replay import analyze, extract
from measure_visibility import visible_lines


def first_edit_visibility(events, wire):
    """Measure the exact old text chosen by the recorded first edit."""
    last_body, latest, calls, pending = None, {}, {}, {}
    for row in map(json.loads, events.read_text().splitlines()):
        if row["kind"] == "model_started":
            path = wire / f'{row["seq"]}.json'
            if path.exists():
                last_body = json.loads(path.read_text())
        elif row["kind"] == "tool_started":
            intent = row["intent"]
            if isinstance(intent["effect"], dict) and "files" in intent["effect"]:
                call = intent["call"]
                if call["tool"] == "edit_file":
                    planned = [(call["path"], edit["old"]) for edit in call["edits"]]
                elif call["tool"] == "apply_patch":
                    planned = [(edit["path"], edit["old"]) for edit in call["edits"]]
                else:
                    return {"tool": call["tool"]}
                visible = visible_lines(last_body, calls, latest)
                return {
                    "tool": call["tool"], "fragments": len(planned),
                    "fragments_visible": sum(
                        covers(visible[path, latest.get(path)], fragment) for path, fragment in planned
                    ),
                }
            pending[intent["execution_id"]] = intent
        elif row["kind"] == "tool_finished":
            intent = pending.pop(row["execution_id"], None)
            digest = row["result"].get("file_read_sha256")
            if intent and digest and intent["call"]["tool"] == "read_file":
                path = intent["call"]["path"]
                latest[path] = digest
                if intent.get("replay"):
                    calls[intent["replay"]["call"]["call_id"]] = (path, digest)
    return {}


def covers(lines, fragment):
    return any(fragment in "\n".join(text for _, (_, text) in section) + "\n"
               for _, section in groupby(enumerate(sorted(lines)),
                                          key=lambda row:row[1][0] - row[0]))


def replay(runner, case, out):
    events, private = extract(case, out)
    project_instructions = case / "workspace/AGENTS.md"
    records = {}
    env = {key: os.environ[key] for key in ("PATH", "TMPDIR", "LANG") if key in os.environ}
    for name in ("six", "two"):
        wire = out / name
        wire.mkdir()
        if name == "two":
            env.update(JIGUANG_EVAL_DISCOVERY_TWO="1", JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH="1")
        subprocess.run([runner, events, private, wire, project_instructions], env=env, check=True)
        records[name] = analyze(out, wire, require_original_length=name=="six")
        records[name]["first_edit"] = first_edit_visibility(events, wire)
    last = max((out / "two").glob("*.json"), key=lambda path:int(path.stem))
    return {
        "case": case.name, **records,
        "saved_wire_bytes": records["six"]["wire_bytes"] - records["two"]["wire_bytes"],
        "one_extra_request_at_last_observed_size": last.stat().st_size,
    }


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--runner", type=Path, required=True)
    cli.add_argument("--out", type=Path, required=True)
    cli.add_argument("cases", type=Path, nargs="+")
    args = cli.parse_args()
    args.out.mkdir(mode=0o700)
    results = [replay(args.runner.resolve(), case.resolve(), args.out / case.name) for case in args.cases]
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
