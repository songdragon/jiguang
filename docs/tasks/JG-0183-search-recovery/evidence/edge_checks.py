#!/usr/bin/env python3
"""Check extra search boundaries through Fake CLI and the durable tool result."""

import argparse
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0073-blind-self-development/evidence"))
from public_checks import WorkspaceFixture, binary


def edge_cases():
    narrow = "q" * 510
    unicode = "é" * 100 + "终"
    repeated = "match_target"
    return (
        ("long_literal_near_cap", "a" * 530 + narrow + "b" * 540, narrow),
        ("long_literal_at_end", "a" * 530 + narrow, narrow),
        ("unicode_full_match", "界" * 190 + unicode + "β" * 300, unicode),
        ("first_match", "a" * 530 + repeated + "m" * 620 + repeated + "z" * 530, repeated),
        ("exact_short_line", " " + "k" * 499 + repeated, repeated),
    )


def verify(fixture, name, raw, query):
    (fixture.repo / "edge.txt").write_text(raw + "\n")
    heading, row = fixture.search(query).splitlines()
    assert heading.startswith("Matches: 1.") and row.startswith("edge.txt:1:"), row
    preview = row.removeprefix("edge.txt:1:")
    measured = len(preview.encode())
    if len(raw.encode()) <= 512:
        return {"name": name, "preview_bytes": measured, "passed": preview == raw}
    body = preview.removeprefix("…").removesuffix("…")
    start = raw.find(body)
    first = raw.find(query)
    end = start + len(body)
    minimum = query if len(query.encode()) <= 256 else query.encode()[:128].decode(errors="ignore")
    passes = (bool(body) and measured <= 512 and 0 <= start <= first
              and first + len(minimum) <= end
              and (start > 0) == preview.startswith("…")
              and (end < len(raw)) == preview.endswith("…"))
    return {"name": name, "preview_bytes": measured, "passed": passes}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    with TemporaryDirectory(prefix="search-edge-", dir=args.case) as folder:
        fixture = WorkspaceFixture(binary(args.case), Path(folder))
        results = [verify(fixture, *case) for case in edge_cases()]
    print(json.dumps(results, indent=2))
    if all(record["passed"] for record in results):
        return 0
    source = Path("crates/jiguang-platform/src/tools.rs")
    lines = (args.case / "workspace" / source).read_text().splitlines()
    definitions = [number for number, line in enumerate(lines, 1)
                   if line.startswith("fn search_preview(")]
    if len(definitions) == 1:
        print(f" --> {source}:{definitions[0]}:1", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
