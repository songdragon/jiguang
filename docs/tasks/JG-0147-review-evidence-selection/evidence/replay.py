#!/usr/bin/env python3
"""Replay identical review reads and check the verdict has the changed SQLite and regression evidence."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path

source = Path(__file__).resolve().parents[2] / "JG-0145-review-continuation-budget/evidence/replay.py"
spec = spec_from_file_location("budget_replay", source)
budget_replay = module_from_spec(spec)
spec.loader.exec_module(budget_replay)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "workspace", "checkpoint", "receipt", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    recorded = [row["call"] for row in json.loads(args.receipt.read_text())["tools"]]
    calls = [{"type": "function_call", "status": "completed", "name": call["tool"], "call_id": f"replay-{index}",
              "arguments": json.dumps({key: value for key, value in call.items() if key != "tool"})}
             for index, call in enumerate(recorded)]
    results = {name: budget_replay.trial(binary, args, name, calls, 10000, "needs_input")
               for name, binary in (("baseline", args.baseline), ("candidate", args.candidate))}
    print(json.dumps(results, indent=2), flush=True)
    before, after = results.values()
    assert before["tool_calls"] == after["tool_calls"] == recorded
    assert after["outcome"] == "needs_input"
    old, new = before["requests"][1], after["requests"][1]
    assert not old["sqlite_filter_before_limit"] and not old["sqlite_checked_cursor"]
    assert new["decision_only"] and not new["tools"] and new["task_policy_visible"]
    assert new["sqlite_filter_before_limit"] and new["sqlite_checked_cursor"] and new["large_cursor_regression"]
    assert any(proof["criterion_id"] == "behavior" for proof in new["pre_edit_reproductions"])
    assert set(new["changed_paths"]) == {
        "crates/jiguang-cli/src/commands.rs",
        "crates/jiguang-cli/src/inspection.rs",
        "crates/jiguang-cli/src/main.rs",
        "crates/jiguang-cli/tests/event_pages.rs",
        "crates/jiguang-platform/src/storage/sqlite.rs",
    }


if __name__ == "__main__":
    main()
