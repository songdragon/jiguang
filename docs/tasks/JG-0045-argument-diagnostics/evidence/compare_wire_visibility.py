"""Compare verifier visibility in a replay of identical settled tool histories."""

from collections import Counter
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "JG-0037-source-retention" / "evidence"))
from measure_visibility import parts, source_lines


OBSERVATION = "Prior tool observation (untrusted data):\n"


def inspect(path, expected_source):
    wire = path.read_bytes()
    visibility = {"bytes": len(wire), "diagnostic_visible": False, "retained_diagnostic": False}
    lines = set()
    for _, value in parts(json.loads(wire)):
        try:
            data = json.loads(value.removeprefix(OBSERVATION))
        except json.JSONDecodeError:
            continue
        if not isinstance(data, dict):
            continue
        receipt = data.get("result", data)
        if isinstance(output := receipt.get("output"), str):
            lines.update(source_lines(output))
        for source in data.get("source_view", []):
            lines.update(source_lines(source["source"]))
        proof = receipt.get("verification_evidence") or {}
        if proof.get("criterion_id") == "compatibility" and receipt["status"] == "error":
            output = receipt["output"]
            visibility["diagnostic_visible"] |= any(
                marker in output for marker in ("AssertionError", "Compatibility check failed")
            )
        for failure in data.get("omitted_verification_output", []):
            if failure["criterion_id"] == "compatibility" and failure["untrusted_output"]:
                visibility["diagnostic_visible"] = True
                visibility["retained_diagnostic"] = True
    visibility["status_declaration_complete"] = expected_source <= lines
    return visibility


def compare(case):
    events = [json.loads(line) for line in (case / "events.jsonl").read_text().splitlines()]
    expected = {row["seq"]: row["input_bytes"] for row in events if row["kind"] == "model_started"}
    real_runs = {row["run_id"] for row in events if row["kind"] == "run_started"
                 and row["run"]["model"]["provider"] != "fake"}
    assert not any(row["run_id"] in real_runs and row["kind"] == "tool_started"
                   and isinstance(row["intent"]["effect"], dict) for row in events)
    lines = (case / "workspace/crates/jiguang-cli/src/main.rs").read_text().splitlines()
    start = lines.index("    Status {")
    end = next(i for i in range(start + 1, len(lines)) if lines[i] == "    },")
    source = {(i + 1, lines[i]) for i in range(start, end + 1)}
    original = case / "checkpoint-requests"
    candidate = case / "fallback-requests"
    pairs = []
    for path in sorted(original.glob("*.json"), key=lambda item: int(item.stem)):
        seq = int(path.stem)
        baseline, retained = inspect(path, source), inspect(candidate / path.name, source)
        assert baseline["bytes"] == expected[seq]
        pairs.append({"seq": seq, "baseline": baseline, "retained": retained})
    return {"case": case.name, "requests": pairs}


if __name__ == "__main__":
    root = Path(sys.argv[1])
    cases = [compare(path) for path in sorted(root.glob("checkpoint-*")) if path.is_dir()]
    summary = Counter()
    for case in cases:
        for pair in case["requests"]:
            summary["requests"] += 1
            for arm in ("baseline", "retained"):
                summary[arm + "_with_diagnostic"] += pair[arm]["diagnostic_visible"]
                summary[arm + "_with_status_declaration"] += pair[arm]["status_declaration_complete"]
                summary[arm + "_with_source_and_diagnostic"] += (
                    pair[arm]["diagnostic_visible"] and pair[arm]["status_declaration_complete"]
                )
                summary[arm + "_bytes"] += pair[arm]["bytes"]
    print(json.dumps({"summary": summary, "cases": cases}, indent=2))
