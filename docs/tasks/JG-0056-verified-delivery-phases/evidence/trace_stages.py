"""Count phase guidance only in requests whose encoded length matches the ledger."""

import argparse
from collections import Counter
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


def inspect(binary, trial):
    path = trial / "events.jsonl"
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    provider = json.loads((trial / "runner.json").read_text())["provider"]
    store = trial / "state"
    if provider == "deepseek":
        store, = store.glob("*/*/private-model-replay")
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT") if key in os.environ}
    markers, unmatched = [], []
    with tempfile.TemporaryDirectory(prefix="jiguang-phases-trace-") as output:
        for seq, length in eligible_requests(rows):
            process = subprocess.run(
                [binary, path, store, output, trial / "workspace" / "AGENTS.md"],
                env={**env, "JIGUANG_TRACE_CHECKED_REQUEST_SEQ": str(seq)},
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=15,
            )
            if process.returncode:
                unmatched.append(seq)
                continue
            file = Path(output) / f"{seq}.json"
            raw = file.read_bytes()
            file.unlink()
            assert len(raw) == length
            match = re.search(rb"Implementation phase (\d+/\d+) \(registered checkpoint: ([^)]+)\)", raw)
            if match:
                stage = " ".join(token.decode() for token in match.groups())
            elif b"Each implementation checkpoint has passed at least once." in raw:
                stage = "final_snapshot"
            else:
                stage = "no_phase"
            markers.append({"seq": seq, "stage": stage, "input_bytes": length})
    return {
        "trial": trial.name, "requests": markers,
        "counts": Counter(item["stage"] for item in markers), "unmatched": unmatched,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("trial", type=Path)
    args = parser.parse_args()
    print(json.dumps(inspect(args.binary, args.trial), indent=2, ensure_ascii=False))
