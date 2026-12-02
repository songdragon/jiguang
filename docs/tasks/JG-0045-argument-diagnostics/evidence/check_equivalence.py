"""Check that the alternate compatibility diagnostic leaves the verdict intact."""

import argparse
import hashlib
import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "JG-0040-long-self-development-evaluation" / "evidence"))
from public_status import compatibility


def verdict(reference, candidate, detailed):
    with tempfile.TemporaryDirectory(prefix="jiguang-diagnostic-equivalence-") as directory:
        try:
            compatibility(reference, candidate, Path(directory), argument_diagnostics=detailed)
        except AssertionError:
            return {"passed": False, "exception": "AssertionError"}
        except SystemExit as error:
            assert isinstance(error.code, str)
            return {"passed": False, "diagnostic": error.code}
    return {"passed": True}


def check(reference, candidate, expected):
    terse = verdict(reference, candidate, False)
    detailed = verdict(reference, candidate, True)
    assert terse["passed"] == detailed["passed"] == expected
    return {"sha256": hashlib.sha256(candidate.read_bytes()).hexdigest(),
            "traceback_mode": terse, "detailed_mode": detailed}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--failed-patch", type=Path, required=True)
    parser.add_argument("--accepted-patch", type=Path, required=True)
    args = parser.parse_args()
    failed = check(args.reference, args.failed_patch, False)
    output = failed["detailed_mode"]["diagnostic"]
    assert "status --checks --after 1" in output and "Expected exit 2" in output and "Observed exit 0" in output
    print(json.dumps({
        "frozen_patch": failed,
        "previously_delivered_patch": check(args.reference, args.accepted_patch, True),
    }, indent=2))
