#!/usr/bin/env python3
"""Replay storage declaration discovery and the actual Flash regression-creation request."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path

source = Path(__file__).resolve().parents[2] / "JG-0150-cold-first-edit-evidence/evidence/replay.py"
spec = spec_from_file_location("first_write", source)
first_write = module_from_spec(spec)
spec.loader.exec_module(first_write)

STORAGE = "crates/jiguang-platform/src/storage/sqlite.rs"
SEARCH_IMPL = "crates/jiguang-platform/src/tools.rs"


def capture(binary, case, args, label, replies, changed_paths):
    directory = args.out / case / label
    report = first_write.trial(binary, case, args.archive, directory, args.cached, replies, changed_paths)
    last = report["requests"][-1]
    request = json.loads((directory / f"request-{len(replies) + 1}.json").read_text())
    text = json.dumps(request, ensure_ascii=False)
    last["observed_store_read_declaration"] = "fn read(&self, task_id: &str, after: u64)" in text
    last["registered_fake_fixture"] = all(marker in text for marker in (
        "GOAL --fake-script SCRIPT --accept CHECK", "criterion_id equal to CHECK.id", "persisted tool result"))
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "archive", "out"):
        parser.add_argument(f"--{name}", type=lambda p: Path(p).resolve(), required=True)
    parser.add_argument("--cached", type=lambda p: Path(p).resolve())
    parser.add_argument("--guards", action="store_true", help="Replay an exact duplicate with a different call ID.")
    args = parser.parse_args()
    runs = {}
    for case, changed_paths in (("openai-events", ()), ("deepseek-search", (SEARCH_IMPL,))):
        replies = first_write.recorded_replies(args.archive / case / "events.jsonl", 1 if not changed_paths else 2)
        if case == "openai-events":
            replies.append(([first_write.call("search", "storage-declaration", query="fn read(", path=STORAGE)],
                            {"input_tokens": 2847, "output_tokens": 113}))
        runs[case] = {label: capture(binary, case, args, label, replies, changed_paths)
                      for label, binary in (("baseline", args.baseline), ("candidate", args.candidate))}
    old, new = (run["requests"] for run in runs["openai-events"].values())
    assert "search" not in old[1]["tools"] and "search" in new[1]["tools"]
    assert not old[2]["observed_store_read_declaration"] and new[2]["observed_store_read_declaration"]
    assert any(call["tool"] == "read_file" and call["path"] == STORAGE for call in new[2]["preceding_runtime_calls"])
    old, new = (run["requests"][-1] for run in runs["deepseek-search"].values())
    assert old["tools"] == new["tools"] == ["create_file"]
    assert not old["registered_fake_fixture"] and new["registered_fake_fixture"]
    if args.guards:
        case = "openai-events"
        replies = first_write.recorded_replies(args.archive / case / "events.jsonl", 1)
        replies.extend(([first_write.call("search", f"storage-{index}", query="fn read(", path=STORAGE)],
                        {"input_tokens": 2847, "output_tokens": 113}) for index in range(2))
        guard = capture(args.candidate, case, args, "duplicate", replies, ())
        calls = [call for req in guard["requests"] for call in req["preceding_calls"]
                 if call.get("path") == STORAGE]
        assert [call["tool"] for call in calls] == ["search", "read_file"]
        assert guard["requests"][-1]["observed_store_read_declaration"]
        runs["duplicate_definition_lookup"] = guard
    print(json.dumps(runs, indent=2), flush=True)


if __name__ == "__main__":
    main()
