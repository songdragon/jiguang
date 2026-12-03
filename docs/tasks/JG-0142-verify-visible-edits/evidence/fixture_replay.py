#!/usr/bin/env python3
"""Compare read-only fixture evidence using the same frozen Flash continuation."""

import argparse
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
spec = spec_from_file_location("verification_replay", Path(__file__).with_name("replay.py"))
verification_replay = module_from_spec(spec)
spec.loader.exec_module(verification_replay)
capture = verification_replay.capture
body_text = verification_replay.preflight_replay.body_text


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("baseline", "candidate", "workspace", "checkpoint", "out"):
        parser.add_argument(f"--{arg}", type=lambda path: Path(path).resolve(), required=True)
    args = parser.parse_args()
    args.out.mkdir()
    results = {}
    for label, binary in (("baseline", args.baseline), ("candidate", args.candidate)):
        trial = args.out / label
        summary = capture(binary, args.workspace, args.checkpoint, trial, "deepseek-search")
        request = json.loads((trial / "request.json").read_text())
        facts = next(
            row["observed_fake_fixture"]
            for line in body_text(request).splitlines()
            if line.startswith("{") and "observed_fake_fixture" in (row := json.loads(line))
        )
        source = "\n".join(facts.get("untrusted_read_only_source", []))
        summary.update(binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                       example=facts["example"], example_bytes=len(source.encode()),
                       has_cli_invocation=all(marker in source for marker in
                                              ("CARGO_BIN_EXE_jiguang", '"--fake-script"', '"--accept"')))
        results[label] = summary
    before, after = results.values()
    assert before["example_bytes"] == 0 and after["has_cli_invocation"], results
    assert 0 < after["example_bytes"] <= 5 * 1024, results
    assert before["source"] == after["source"] and after["example"] not in after["source"], results
    assert before["tools"] == after["tools"] == ["request_input", "edit_file"], results
    assert not after["pre_model_tools"], results
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
