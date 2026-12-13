"""Paired local CLI timings. Includes startup, source checks and derivation."""
import json
import statistics
import sys
import tempfile
from pathlib import Path
from time import perf_counter_ns

from contracts import BINARY, FROZEN, Sandbox, digest


def measure(r, proposal, binaries):
    samples = {name: [] for name in binaries}
    args = ("project", "contracts", *r.args, "--check", json.dumps(proposal))
    for turn in range(11):
        for name in list(binaries)[::1 if turn % 2 else -1]:
            start = perf_counter_ns()
            result = r.command(binaries[name], *args)
            elapsed = (perf_counter_ns() - start) / 1e6
            assert json.loads(result)["assessment"]["decision"] == "suggestion"
            if turn:
                samples[name].append(elapsed)
    assert r.source.read_text() == r.initial
    return {name: round(statistics.median(times), 2) for name, times in samples.items()}


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Enable assertions.")
    before, = sys.argv[1:]
    binaries = {"baseline": Path(before).resolve(), "shadow": BINARY}
    records = json.loads((FROZEN / "paired.json").read_text())["results"]
    cases = json.loads((FROZEN / "cases.json").read_text())["cases"]
    results = {}
    for case in cases:
        if case["id"] in {"label", "dispatch", "reverse"}:
            row = next(r for r in records if r["name"] == case["id"])
            with tempfile.TemporaryDirectory() as home:
                results[case["id"]] = measure(Sandbox(Path(home), case),
                                              row["attempts"][0]["proposal"], binaries)
    print(json.dumps(dict(sha256={name: digest(b) for name, b in binaries.items()},
                          repetitions=10, cli_median_ms=results), indent=2))
