"""Measure current source visibility across replays of the same check failure."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "JG-0045-argument-diagnostics" / "evidence"))
from compare_wire_visibility import inspect, source_lines


TARGET = "crates/jiguang-cli/src/main.rs"
DEFAULT_VARIANTS = ("source", "joint")


def declaration(path):
    lines = path.read_text().splitlines()
    start = lines.index("    Status {")
    end = next(index for index in range(start + 1, len(lines)) if lines[index] == "    },")
    return {(index + 1, lines[index]) for index in range(start, end + 1)}


def observed_at_requests(case, source, sequences, expected):
    current_digest = hashlib.sha256(source.read_bytes()).hexdigest()
    reads, known, eligible = set(), set(), set()
    for line in (case / "events.jsonl").read_text().splitlines():
        event = json.loads(line)
        if event["kind"] == "tool_started":
            intent = event["intent"]
            if intent["call"]["tool"] == "read_file" and intent["call"]["path"] == TARGET:
                reads.add(intent["execution_id"])
        if event["kind"] == "tool_finished" and event["execution_id"] in reads:
            result = event["result"]
            if result["status"] == "ok" and result.get("file_read_sha256") == current_digest:
                known.update(source_lines(result["output"]))
        if event["seq"] in sequences and expected <= known:
            eligible.add(event["seq"])
    return eligible


def output_allowance(path):
    wire = json.loads(path.read_bytes())
    return wire.get("max_output_tokens", wire.get("max_tokens"))


def compare(case, replay, variants):
    arms = ("diagnostic", *variants)
    source = case / "workspace" / TARGET
    expected = declaration(source)
    sequences = {int(path.stem) for path in (case / "fallback-requests").glob("*.json")}
    eligible = observed_at_requests(case, source, sequences, expected)
    summary = Counter(requests=len(sequences), previously_observed=len(eligible))
    differences = []
    for name in arms:
        assert {int(path.stem) for path in (replay / name).glob("*.json")} == sequences
    for seq in sorted(sequences):
        filename = f"{seq}.json"
        baseline = replay / "diagnostic" / filename
        assert baseline.read_bytes() == (case / "fallback-requests" / filename).read_bytes()
        base_output = output_allowance(baseline)
        results = {}
        for name in arms:
            path = replay / name / filename
            observed = inspect(path, expected)
            both = observed["diagnostic_visible"] and observed["status_declaration_complete"]
            assert not observed["status_declaration_complete"] or seq in eligible
            output = output_allowance(path)
            summary.update({
                name + "_with_declaration": int(observed["status_declaration_complete"]),
                name + "_with_diagnostic": int(observed["diagnostic_visible"]),
                name + "_with_both": int(both),
                name + "_bytes": observed["bytes"],
                name + "_output_allowance": output,
                name + "_lower_output_allowance": int(output < base_output),
            })
            results[name] = {
                "declaration": observed["status_declaration_complete"],
                "diagnostic": observed["diagnostic_visible"],
                "output_allowance": output,
                "bytes": observed["bytes"],
            }
        if any(results[name] != results["diagnostic"] for name in variants):
            differences.append({"seq": seq, "variants": results})
    provider = json.loads((case / "runner.json").read_text())["provider"]
    return {"case": case.name, "provider": provider, "summary": summary, "differences": differences}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("prior_trials", type=Path)
    parser.add_argument("replayed_requests", type=Path)
    parser.add_argument("--variant", action="append")
    args = parser.parse_args()
    cases = [compare(args.prior_trials / case.name, case, args.variant or DEFAULT_VARIANTS)
             for case in sorted(args.replayed_requests.iterdir()) if case.is_dir()]
    assert cases, "No replayed cases found."
    total = Counter()
    by_provider = {}
    for case in cases:
        total.update(case["summary"])
        by_provider.setdefault(case["provider"], Counter()).update(case["summary"])
    print(json.dumps({"summary": total, "by_provider": by_provider, "cases": cases}, indent=2))


if __name__ == "__main__":
    main()
