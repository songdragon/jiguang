#!/usr/bin/env python3
"""Check production behavior of incomplete candidates without changing their frozen grade."""

import argparse
from contextlib import redirect_stderr, redirect_stdout
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
BENCH = TASKS / "JG-0073-blind-self-development/evidence"
sys.path.insert(0, str(BENCH))
from grade import PUBLIC, HOLDOUTS, WorkspaceFixture, attempt, binary, migration


def check(case):
    receipt = json.loads((case / "receipt.json").read_text())
    expected = receipt["grade"]["patch_sha256"]
    workspace = case / "workspace"
    task = receipt["subject"]
    assert receipt["ledger"]["first_write"] and not receipt["grade"]["pass"]
    before = migration.paths_and_patch(workspace)
    assert sha256(before[1].encode()).hexdigest() == expected
    result = {"case": case.name, "patch_sha256": expected, "build": False,
              "public_behavior": None, "retained_behavior": None}
    with (case / "partial-behavior.log").open("x") as log, redirect_stdout(log), redirect_stderr(log):
        try:
            program = binary(case)
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
            pass
        else:
            result["build"] = True
            with TemporaryDirectory(prefix="partial-", dir=case) as directory:
                root = Path(directory)
                for label, function in (("public_behavior", PUBLIC[task]), ("retained_behavior", HOLDOUTS[task])):
                    print(label, flush=True)
                    base = root / label
                    base.mkdir()
                    fixture = WorkspaceFixture(program, base)
                    result[label] = attempt(lambda: function(fixture))
    assert before == migration.paths_and_patch(workspace)
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", required=True, type=Path)
    check(parser.parse_args().case.resolve())
