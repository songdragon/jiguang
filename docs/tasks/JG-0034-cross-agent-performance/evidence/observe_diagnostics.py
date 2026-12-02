"""Observe feedback available to the model after a failed patch or check."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile


def observe(binary, root, label, calls, verify, source=""):
    repo = root / label
    repo.mkdir()
    subprocess.run(["git", "init", "-q", "--template=", repo], check=True)
    (repo / "example.rs").write_text(source)
    script = root / f"{label}.json"
    script.write_text(json.dumps([
        *({"action": "tool", "call": call} for call in calls),
        {"action": "finish", "message": "Fixture done"},
    ]))
    common = [binary, "--workspace", repo, "--data-dir", root / f"{label}-state"]
    subprocess.run([*common, "run", label, "--verify", json.dumps(verify), "--fake-script", script],
                   capture_output=True, timeout=15)
    events = subprocess.check_output([*common, "status", "--events"], text=True, timeout=10)
    return [e["result"] for e in map(json.loads, events.splitlines()) if e["kind"] == "tool_finished"]


def main(binary):
    text = "let item = 1;\n// unrelated\nlet item = 1;\n"
    digest = hashlib.sha256(text.encode()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="jiguang-diagnostics-") as temp:
        root = Path(temp)
        errors = {}
        for label, old in [("missing", "let missing = 2;"), ("ambiguous", "let item = 1;")]:
            edit = {"path": "example.rs", "expected_sha256": digest, "old": old, "new": "let item = 3;"}
            errors[label], = observe(binary, root, label,
                                     [{"tool": "apply_patch", "edits": [edit]}], ["true"], text)
        prefix = "compiler context\n"
        tail = "diagnostic sentinel: expected Token, found Value"
        failed, = observe(binary, root, "long-failure",
                          [{"tool": "verify", "criterion_id": "check-1"}],
                          [sys.executable, "-I", "-c",
                           f"import sys; sys.stderr.write({prefix!r}*480+{tail!r}); sys.exit(1)"])
    stderr = failed["output"].split("\nstderr:\n", 1)[1]
    print(json.dumps({
        "missing_patch": errors["missing"]["output"],
        "ambiguous_patch": errors["ambiguous"]["output"],
        "same_patch_diagnostic": errors["missing"]["output"] == errors["ambiguous"]["output"],
        "long_failure_tail_visible": tail in stderr,
        "long_failure_prefix_visible": prefix in stderr,
        "long_failure_artifacts": len(failed["artifacts"]),
        "long_failure_exit_code": failed["verification_evidence"]["exit_code"],
    }, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
