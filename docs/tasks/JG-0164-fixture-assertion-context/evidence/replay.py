#!/usr/bin/env python3
"""Check that nearby assertions survive the repair projection for the saved GLM failure."""

import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0161-regression-adequacy/evidence"))
from replay_glm import trial


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "out"):
        parser.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    args.out.mkdir()
    before = trial(args.before, args.out / "before")
    after = trial(args.after, args.out / "after")
    assert before["resolved_sites"] == after["resolved_sites"] == [184, 123]
    assert before["quality_sites"] == after["quality_sites"] == [92, 108]
    assert not before["fixture_row_assertions_visible"] and after["fixture_row_assertions_visible"]
    assert len(before["source_reads"]) == len(after["source_reads"]) == 2
    assert before["tools"] == after["tools"]
    print(json.dumps({"before": before, "after": after}, indent=2))
