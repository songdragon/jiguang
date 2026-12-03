#!/usr/bin/env python3
"""Compare two sealed cold matrices without changing independent grade semantics."""

import argparse
import json
from pathlib import Path


def matrix(path):
    manifest = json.loads((path / "manifest.json").read_text())
    results = json.loads((path / "matrix.json").read_text())
    if results["errors"]:
        raise ValueError(f"Missing matrix results in {path}: {results['errors']}")
    reports = {case["case"]: case for case in results["cases"]}
    if set(reports) != {case["case"] for case in manifest["cases"]}:
        raise ValueError(f"Manifest and matrix cases differ in {path}")
    return manifest, reports


def summary(case):
    ledger = case["ledger"]
    report = ledger["report"]
    grade = case["grade"]
    metered = [request["usage"] for request in case["requests"] if request.get("usage")]
    known_input = sum(usage["input_tokens"] for usage in metered)
    known_output = sum(usage["output_tokens"] for usage in metered)
    if known_input + known_output != report["known_tokens"]:
        raise ValueError(f"Token receipts and ledger differ in {case['case']}")
    return {
        "outcome": report["outcome"],
        "cause": report["message"],
        "steps": report["steps"],
        "known_input": known_input,
        "known_output": known_output,
        "reserved_without_usage": report["estimated_tokens"],
        "unmeasured_requests": report["unmeasured_requests"],
        "model_errors": ledger["model_errors"],
        "first_write": ledger["first_write"],
        "source_reads": ledger["observed_source_overlap"],
        "repeated_checks_on_same_snapshot": ledger["same_snapshot_same_result_verification_repeats"],
        "scope": grade["scope"],
        "independent_checks": grade["checks"],
        "independent_pass": grade["pass"],
        "patch_sha256": grade["patch_sha256"],
        "missing_checks": report["missing_checks"],
    }


def compare(old, new):
    prior_plan, prior = matrix(old)
    plan, current = matrix(new)
    for key in ("budget", "review_before_completion", "desktop_cases"):
        if prior_plan[key] != plan[key]:
            raise ValueError(f"The sealed matrices differ in {key}")
    if set(prior) != set(current):
        raise ValueError("The matrix case sets differ")
    for case, info in ((case["case"], case) for case in plan["cases"]):
        before = next(item for item in prior_plan["cases"] if item["case"] == case)
        for key in ("commit", "tree", "prompt_sha256", "model_args"):
            if info[key] != before[key]:
                raise ValueError(f"{case} differs in {key}")
    cases = {case: {"before": summary(prior[case]), "after": summary(current[case])}
             for case in sorted(current)}
    return {
        "before_binary": prior_plan["binary_sha256"],
        "after_binary": plan["binary_sha256"],
        "budget": plan["budget"],
        "desktop": [{"app": row["app"], "case": row["case"],
                     "pass": row["independent_grade"]["pass"]} for row in plan["desktop_cases"]],
        "cases": cases,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    options = parser.parse_args()
    print(json.dumps(compare(options.before, options.after), ensure_ascii=False, indent=2))
