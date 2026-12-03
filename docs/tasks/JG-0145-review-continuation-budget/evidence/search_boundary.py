#!/usr/bin/env python3
"""Exercise the published UTF-8 preview limit on an independently built candidate."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
independent = Path(__file__).resolve().parents[2] / "JG-0073-blind-self-development/evidence"
sys.path.insert(0, str(independent))
from grade import migration
from public_checks import WorkspaceFixture, binary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--verify", action="store_true", help="Build the case from current source and enforce the limit.")
    args = parser.parse_args()
    manifest = json.loads((args.case / "case.json").read_text())
    assert manifest["task"] == "search", manifest
    candidate = binary(args.case) if args.verify else args.case / "target/debug/jiguang"
    literal = "needle"
    source = "界" * 400 + literal + "界" * 400
    with TemporaryDirectory(prefix="jg145-search-") as directory:
        fixture = WorkspaceFixture(candidate, Path(directory))
        (fixture.repo / "sample.txt").write_text(source + "\n")
        output = fixture.search(literal)
    prefix = "sample.txt:1:"
    row, = [row for row in output.splitlines() if row.startswith(prefix)]
    preview = row.removeprefix(prefix)
    size = len(preview.encode())
    patch = migration.paths_and_patch(args.case / "workspace")[1].encode()
    print(json.dumps({"candidate_patch_sha256": sha256(patch).hexdigest(),
                      "input_utf8_bytes": len(source.encode()), "preview_utf8_bytes": size, "documented_limit": 512,
                      "literal_visible": literal in preview, "prefix_omitted": preview.startswith("…"),
                      "suffix_omitted": preview.endswith("…"), "passes_limit": size <= 512}, indent=2))
    if args.verify:
        assert size <= 512 and literal in preview and preview.startswith("…") and preview.endswith("…"), (
            f"Long-line preview is {size} UTF-8 bytes; expected at most 512 with the literal and both omission markers."
        )


if __name__ == "__main__":
    main()
