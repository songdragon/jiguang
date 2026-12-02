#!/usr/bin/env python3
"""Check that an edited assertion still rejects a semantic mutation."""

import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(TASKS / "JG-0064-budgeted-final-delivery" / "evidence"))
import unseen

FROZEN = TASKS / "JG-0066-context-budget-and-discovery" / "evidence" / "flash-failed-regression.diff"
ASSERTION = 'assert_eq!(decoded.collect::<Vec<u8>>(), b"foo bar%2");'
HELPER_CALL = "let _ = after_percent_sign(&mut bytes);"


def replace_once(source, before, after):
    assert source.count(before) == 1, before
    return source.replace(before, after, 1)


def grade(name, out, archive, rustc):
    case = out / name
    prep = unseen.prepare_case("percent-encoding", case, archive, rustc)
    workspace = Path(prep["workspace"])
    unseen.migration.succeeded(unseen.migration.run(["git", "apply", "--binary", FROZEN], workspace))
    source = workspace / "src/lib.rs"
    text = source.read_text()
    if name != "recorded":
        text = replace_once(text, ASSERTION, ASSERTION.replace('b"foo', 'b"oo'))
    if name == "implementation-mutated":
        text = replace_once(
            text, HELPER_CALL,
            "if after_percent_sign(&mut bytes).is_none() {\n                    len += 1;\n                }",
        )
    source.write_text(text)
    result = unseen.judge(prep, case)
    if name == "recorded":
        assert result["patch_sha256"] == unseen.live.common.sha(FROZEN)
    if name != "test-repaired":
        log = (case / "independent-quality.log").read_text()
        assert "test tests::percent_decode_remaining_decoded_len ... FAILED" in log
    return result


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("out", type=Path)
    cli.add_argument("archive", type=Path)
    cli.add_argument("upstream_rustc", type=Path)
    args = cli.parse_args()
    out = args.out.resolve()
    out.mkdir()
    results = {
        name: grade(name, out, args.archive.resolve(), args.upstream_rustc.resolve())
        for name in ("recorded", "test-repaired", "implementation-mutated")
    }
    assert [(r["quality_exit"], r["holdout_exit"]) for r in results.values()] == [
        (101, 0), (0, 0), (101, 101),
    ]
    (out / "receipt.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
