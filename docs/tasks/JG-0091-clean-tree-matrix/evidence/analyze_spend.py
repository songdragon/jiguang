#!/usr/bin/env python3
"""Audit metered requests and retrospectively evaluate one estimate on the frozen matrix."""

import argparse
from collections import defaultdict
import json
from math import ceil
from pathlib import Path
import re

# Compare cross-task predictions with 6 tokens per 100 encoded bytes of extra
# headroom and a fixed 256-token allowance for the envelope.
RATE_UNIT = 1_000_000
MARGIN = 60_000
ENVELOPE = 256
STOP = re.compile(
    r"Token budget has (\d+) remaining\. Required context is estimated at (\d+)"
    r" input tokens and needs (\d+) output tokens\."
)


def estimates(cases):
    by_model = defaultdict(list)
    for row in cases:
        by_model[row["provider"]].append(row)
    for group in by_model.values():
        assert len(group) == 2
        assert all(all(request["usage"] for request in row["requests"]) for row in group)
        for current, reference in (group, reversed(group)):
            yield audit(current, reference)


def calculate(input_bytes, reference_rate):
    return ceil(input_bytes * (reference_rate + MARGIN) / RATE_UNIT) + ENVELOPE


def audit(current, reference):
    requests = current["requests"]
    rates = [ceil(req["usage"]["input_tokens"] * RATE_UNIT / req["input_bytes"]) for req in requests]
    sample_rate = max(ceil(req["usage"]["input_tokens"] * RATE_UNIT / req["input_bytes"])
                      for req in reference["requests"])
    input_tokens = sum(req["usage"]["input_tokens"] for req in requests)
    output_tokens = sum(req["usage"]["output_tokens"] for req in requests)
    report = current["ledger"]["report"]
    assert input_tokens + output_tokens == report["known_tokens"]
    remaining, reserved, floor = map(int, STOP.fullmatch(report["message"]).groups())
    method = requests[-1]["token_reservation"]["input"]["method"]
    if method == "encoded_bytes":
        estimated_bytes = reserved - 128
    else:
        assert method == "deep_seek_flash_messages"
        estimated_bytes = 2 * (reserved - 128)  # Upper byte size that gives that ceiling.
    projected = calculate(estimated_bytes, sample_rate)
    margins = [calculate(req["input_bytes"], sample_rate) - req["usage"]["input_tokens"]
               for req in requests]
    return {
        "case": current["case"], "reference_case": reference["case"],
        "actual_input_tokens": input_tokens, "actual_output_tokens": output_tokens,
        "measured_requests": len(requests), "input_tokens_per_encoded_byte": {
            "min": min(rates) / RATE_UNIT, "max": max(rates) / RATE_UNIT,
        },
        "source_ratio_from_other_task": sample_rate / RATE_UNIT,
        "min_held_out_input_margin": min(margins),
        "underestimates_held_out": sum(margin < 0 for margin in margins),
        "last_request_reserved_output": requests[-1]["token_reservation"]["output_tokens"],
        "remaining_run_tokens": remaining,
        "rejected_input_preflight": reserved, "rejected_output_minimum": floor,
        "inferred_rejected_maximum_bytes": estimated_bytes,
        "counterfactual_input_estimate": projected,
        "counterfactual_output_room": max(0, remaining - projected),
        "first_write": current["ledger"]["first_write"],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("matrix", type=Path)
    args = parser.parse_args()
    matrix = json.loads(args.matrix.read_text())
    assert not matrix["errors"] and len(matrix["cases"]) == 4
    print(json.dumps({"basis": "maximum receipt ratio from same provider's other task",
                      "rate_margin": MARGIN / RATE_UNIT, "envelope_tokens": ENVELOPE,
                      "product_reservation_changed": False,
                      "cases": sorted(estimates(matrix["cases"]), key=lambda item: item["case"])},
                     indent=2))
