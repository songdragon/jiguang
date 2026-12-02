"""Check automatic continuation through the public CLI, without model credentials."""

import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def run_case(binary, root, label, call, expected, verify="true"):
    workspace = root / label
    workspace.mkdir()
    subprocess.run(["git", "init", "-q", "--template=", workspace], check=True)
    (workspace / "input.txt").write_text("Stable contents.\n")
    script = root / f"{label}.json"
    script.write_text(json.dumps([{"action": "tool", "call": call}]))
    common = [str(binary), "--workspace", str(workspace), "--data-dir", str(root / f"{label}-state")]
    result = subprocess.run(
        [*common, "run", "Check continuation with a one-step budget", "--fake-script", script,
         "--verify", json.dumps([verify]), "--max-steps", "1", "--max-runs", "3"],
        capture_output=True, text=True, timeout=25,
    )
    events = subprocess.check_output([*common, "status", "--events"], text=True, timeout=15)
    started = [event["run"] for event in map(json.loads, events.splitlines())
               if event["kind"] == "run_started"]
    for previous, following in zip(started, started[1:]):
        if following["resumed_from"] != previous["id"]:
            raise RuntimeError(f"{label}: continuation lost the previous Run")
    if len(started) != expected or result.returncode != 1:
        raise RuntimeError(
            f"{label}: expected {expected} runs and exit 1; found {len(started)} runs "
            f"and exit {result.returncode}\n{result.stdout}"
        )
    print(f"PASS {label}: {len(started)} Run(s)", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, help="Use an existing build")
    parser.add_argument("--target-dir", type=Path, help="Build the current workspace here")
    parser.add_argument("--baseline", action="store_true", help="Reproduce the original three Runs")
    args = parser.parse_args()
    if (args.binary is None) == (args.target_dir is None):
        parser.error("choose exactly one of --binary or --target-dir")
    if args.target_dir:
        args.target_dir.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            ["cargo", "build", "-q", "-p", "jiguang-cli", "--locked", "--offline",
             "--target-dir", args.target_dir],
            check=True, timeout=120,
        )
    binary = (args.binary or args.target_dir / "debug/jiguang").resolve()
    expected = 3 if args.baseline else 2
    verify_call = {"tool": "verify", "criterion_id": "check-1"}
    with tempfile.TemporaryDirectory(prefix="jg-continuation-") as tmp:
        root = Path(tmp)
        run_case(binary, root, "repeat-read", {"tool": "read_file", "path": "input.txt"}, expected)
        run_case(binary, root, "repeat-passing-check", verify_call, expected)
        run_case(binary, root, "repeat-failing-check", verify_call, expected, verify="false")
        run_case(binary, root, "missing-read", {"tool": "read_file", "path": "missing.txt"}, 1)


if __name__ == "__main__":
    main()
