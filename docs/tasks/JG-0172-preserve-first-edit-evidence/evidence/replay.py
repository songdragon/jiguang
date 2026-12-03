#!/usr/bin/env python3
"""Compare the next request at recorded, unchanged cold discovery checkpoints."""

import argparse
import copy
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
PREVIOUS = TASKS / "JG-0171-deliver-after-first-edit/evidence"
spec = spec_from_file_location("previous", PREVIOUS / "replay.py")
previous = module_from_spec(spec)
spec.loader.exec_module(previous)
builder = previous.builder
ROOT = previous.ROOT
CHECKPOINTS = {
    "deepseek-events": 30,
    "deepseek-search": 28,
    "openai-search": 34,
    "glm-events": 40,
    "glm-search": 23,
}


def seed(out, case):
    builder.checkpoint.prior.bench.prepare(case.rsplit("-", 1)[1], out)
    events = (PREVIOUS / "cold" / case / "events.jsonl").read_text()
    events = events.replace(f"/private/tmp/jg171/cold/{case}", str(out))
    events = events.replace("/Users/songdragon/projects/dragon/agents/coding/jiguang", str(ROOT))
    events = events.replace("/Users/songdragon/.pyenv/versions/3.14.8/bin/python3", sys.executable)
    tape = list(map(json.loads, events.splitlines()))
    prefix = [r for r in tape if r["seq"] <= CHECKPOINTS[case]]
    assert prefix[-1]["kind"] == "tool_finished"
    for row in prefix:
        if row["kind"] == "tool_batch_accepted":
            row.pop("assistant_replay", None)
            for call in row["calls"]:
                call.pop("replay", None)
        if row["kind"] == "tool_started":
            row["intent"].pop("replay", None)
    terminal = copy.deepcopy(tape[-1])
    assert terminal["kind"] == "run_settled"
    terminal["seq"] = prefix[-1]["seq"] + 1
    terminal["at_ms"] = prefix[-1]["at_ms"]
    report = terminal["report"]
    usage = [r["usage"] for r in prefix if r["kind"] == "model_finished"]
    assert all(usage) and report["estimated_tokens"] == 0
    report["known_tokens"] = sum(r["input_tokens"] + r["output_tokens"] for r in usage)
    report["steps"] = sum(r["kind"] == "model_started" for r in prefix)
    report["tools"] = sum(r["kind"] == "tool_started" for r in prefix)
    report["message"] = "Locally closed the recorded prefix at a settled tool observation."
    seed_file = out / "seed.jsonl"
    seed_file.write_text("".join(json.dumps(r) + "\n" for r in [*prefix, terminal]))
    builder.checkpoint.install_cli_checkpoint(out, seed_file)


def observe(binary, out, case):
    seed(out, case)
    result = json.loads(subprocess.check_output([binary, out, "1"], text=True, timeout=90))
    assert not subprocess.check_output(["git", "status", "--porcelain"], cwd=out / "workspace")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--baseline", default="df50b22")
    args = parser.parse_args()
    args.out.mkdir()
    older = args.out / "cold-source"
    older.mkdir()
    archive = args.out / "cold-source.tar"
    with archive.open("wb") as output:
        subprocess.run(["git", "archive", args.baseline, "Cargo.toml", "Cargo.lock", "crates"],
                       cwd=ROOT, stdout=output, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(older, filter="data")
    fixture = TASKS / "JG-0168-cold-budget-calibration/evidence/prepare_request.rs"
    binaries = {label: builder.build(directory, args.out / f"{label}-package", args.target, fixture)
                for label, directory in (("before", older), ("after", ROOT))}
    results = {name: {label: observe(binary, args.out / f"{name}-{label}", name)
                      for label, binary in binaries.items()}
               for name in CHECKPOINTS}
    print(json.dumps(results, indent=2), flush=True)
    paging = results["deepseek-events"]["after"]["wire_facts"]
    dependency = "crates/jiguang-platform/src/storage/sqlite.rs"
    assert paging["cli_ready"] and paging["thinking"] == "disabled", paging
    assert paging["includes_new_method_body_guidance"], paging
    assert any(tool["name"] == "edit_file" and tool["paths"] == [dependency]
               for tool in paging["tools"]), paging
    for case in ("openai-search", "deepseek-search"):
        search = results[case]["after"]["wire_facts"]
        assert search["implementation_path"] == "crates/jiguang-platform/src/tools.rs", search
        assert search["includes_local_compatibility_guidance"], search
        target, = search["source"]
        assert target["shows_caller"] and target["shows_definition"], target
    before, after = (results["glm-search"][label] for label in ("before", "after"))
    assert after["first_candidate"]["repeated_read_receipts"] > 0, after
    assert after["first_candidate"]["input_bytes"] < before["first_candidate"]["input_bytes"]
    assert after["wire_facts"]["has_baseline_assertion_tail"], after
    assert after["fixture_request_bytes"] < before["fixture_request_bytes"], (before, after)


if __name__ == "__main__":
    main()
