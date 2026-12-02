"""Measure anchored source in exact-length Flash request reconstructions."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] /
                       "JG-0054-standalone-verifier-feedback" / "evidence"))
from checked_feedback import eligible_requests


def restored_files(request):
    visible = [
        part["text"] for message in request["messages"] if message["role"] == "user"
        for part in message["content"] if part["type"] == "text"
    ]
    omitted = next(int(match[1]) for part in visible
                   if (match := re.search(r'"omitted_tool_exchanges":\s*(\d+)', part)))
    restored = []
    for part in visible:
        start = part.find('{"source_view"')
        if start == -1:
            continue
        view, _ = json.JSONDecoder().raw_decode(part[start:])
        for item in view["source_view"]:
            if item["version_id"] <= omitted:
                restored.append({"path": item["path"], "version_id": item["version_id"],
                                 "numbered_lines": len(item["source"].splitlines())})
    return omitted, restored


def measure(binary, trial):
    path = trial / "events.jsonl"
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    store, = (trial / "state").glob("*/*/private-model-replay")
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT") if key in os.environ}
    checked, unmatched, restorations = 0, [], []
    with tempfile.TemporaryDirectory(prefix="jiguang-restored-source-") as output:
        for seq, length in eligible_requests(rows):
            result = subprocess.run(
                [binary, path, store, output, trial / "workspace" / "AGENTS.md"],
                env={**env, "JIGUANG_TRACE_CHECKED_REQUEST_SEQ": str(seq)},
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=15,
            )
            if result.returncode:
                unmatched.append(seq)
                continue
            file = Path(output) / f"{seq}.json"
            raw = file.read_bytes()
            file.unlink()
            assert len(raw) == length
            checked += 1
            omitted, files = restored_files(json.loads(raw))
            if files:
                restorations.append({"seq": seq, "input_bytes": length, "omitted": omitted,
                                     "files": files})
    return {"trial": trial.name, "matched": checked, "unmatched": unmatched,
            "restorations": restorations}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("trial", type=Path)
    args = parser.parse_args()
    print(json.dumps(measure(args.binary, args.trial), indent=2))
