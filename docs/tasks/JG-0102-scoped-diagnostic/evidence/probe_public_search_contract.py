#!/usr/bin/env python3
"""Check the published end-of-line contract against the unchanged candidate binary."""

import argparse
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def run(binary):
    with TemporaryDirectory(prefix="jiguang-public-search-") as directory:
        base = Path(directory)
        workspace = base / "workspace"
        workspace.mkdir()
        subprocess.run(["git", "init", "-q", workspace], check=True)
        query = "TAIL-匹配"
        line = "λ" * 370 + query
        (workspace / "sample.txt").write_text(line + "\n")
        script = base / "fake.json"
        script.write_text(json.dumps([
            {"action": "tool", "call": {"tool": "search", "query": query, "path": "sample.txt"}},
            {"action": "tool", "call": {"tool": "verify", "criterion_id": "check-1"}},
            {"action": "finish", "message": "Observe the public search behavior."},
        ]))
        cli = [binary, "--workspace", workspace, "--data-dir", base / "state"]
        subprocess.run([*cli, "run", "Search the sample", "--fake-script", script,
                        "--verify", json.dumps(["grep", "-Fq", query, "sample.txt"])],
                       check=True, capture_output=True, timeout=30)
        events = [json.loads(row) for row in subprocess.check_output(
            [*cli, "status", "--events"], timeout=10).splitlines()]
        row = next(line for event in events if event["kind"] == "tool_finished"
                   for line in event["result"]["output"].splitlines() if line.startswith("sample.txt:1:"))
        result = row.removeprefix("sample.txt:1:")
        return {"probe": "short UTF-8 query at the end of a long line",
                "line_bytes": len(line.encode()), "query_bytes": len(query.encode()),
                "result_bytes": len(result.encode()), "full_query_present": query in result,
                "trailing_ellipsis": result.endswith("…")}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    print(json.dumps(run(args.binary), indent=2))
