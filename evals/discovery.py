"""Evaluate read-only discovery using local, isolated historical Git snapshots.

Run from a full clone after building jiguang-cli --release. No historical code
is compiled or executed. Labels stay outside the clone being scored.
"""
import collections
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target/release/jiguang"
LABELS = ROOT / "docs/tasks/JG-0343-behavior-discovery/README.md"
HISTORY = """
64eb281 jiguang-core/src/run/solution/evidence.rs compact_evidence_and_legacy_evidence_bind_to_the_same_plan
7c2b9e7 jiguang-core/src/solution/arguments.rs schema_hints_locate_misplaced_fields_and_extra_evidence_metadata
def5ebb jiguang-platform/src/tools.rs list_files_accepts_root_aliases_but_rejects_invalid_scopes
459f772 jiguang-core/src/run/solution/submission.rs revision_requires_counterevidence_and_preserves_expected_behavior
1b65c62 jiguang-core/src/run/change_plan.rs baseline_v3_restores_a_settled_plan_without_new_discovery
4868285 jiguang-platform/src/tools/command.rs behavior_check_rejects_cargo_success_when_no_tests_executed
799bb67 jiguang-platform/src/providers/responses.rs usage_preserves_cache_categories_without_double_counting_input
1acd9a9 jiguang-core/src/context/verification.rs scoped_runtime_repair_detects_literal_scalar_casts_in_observed_code
7f8bea1 jiguang-core/src/context/verification.rs bounded_fixture_context_covers_imports_and_helpers_between_launcher_and_test
c5e24bf jiguang-core/src/run/input_calibration.rs nearby_discovery_receipts_bound_a_located_runtime_repair
""".strip()


def evaluate(tmp):
    repo = tmp / "source"
    env = dict(os.environ, JIGUANG_DATA_DIR=str(tmp / "private"), GIT_NO_LAZY_FETCH="1")
    subprocess.run(["git", "clone", "-q", "--local", "--no-hardlinks", "--no-checkout",
                    "--template=", str(ROOT), str(repo)], check=True, env=env)

    def checkout(commit):
        subprocess.run(["git", "-c", "core.hooksPath=/dev/null", "checkout", "-q",
                        "--detach", commit], cwd=repo, check=True, env=env)

    def cli(*args, code=0):
        result = subprocess.run([BINARY, "project", *args], cwd=repo, capture_output=True,
                                text=True, timeout=120, env=env)
        if result.returncode != code:
            raise RuntimeError((args, result.returncode, result.stderr, result.stdout[:300]))
        return result.stdout

    checkout("8b19f93")
    cli("register", ".jiguang/project.json")
    start = time.monotonic()
    report = json.loads(cli("discover", "--base", "a93eaae"))
    cold = time.monotonic() - start
    start = time.monotonic()
    assert report == json.loads(cli("discover", "--base", "a93eaae"))
    warm = time.monotonic() - start
    gate = json.loads(cli("gate", "--base", "a93eaae", code=1))
    unmapped = [p for p in report["paths"] if not p["registered"]]
    assert len(report["paths"]) == 39 and len(unmapped) == gate["unmapped"] == 31
    assert not gate["passed"] and all(c["attempt"] is None for c in gate["checks"])
    labels = re.findall(r"^\| T\d+ \| `([^`]+)` \| `([^`]+)` \| `([^`]+)`", LABELS.read_text(), re.M)
    expected = {(p, target, name) for p, target, name in labels[:9]}
    observed = {(c["argv"][5], " ".join(c["argv"][6:-3]), c["name"]) for c in report["changed_tests"]}
    assert len(labels) == 13 and len(expected) == 9 and observed == expected
    # Remove the task narrative. Do not give the ranker the changed-test bonus.
    summary = repo / "docs/tasks/JG-0342-workbench-reliability/README.md"
    text = summary.read_bytes()
    try:
        summary.unlink()
        blind = json.loads(cli("discover", "--base", "a93eaae", "--production-only"))
    finally:
        summary.write_bytes(text)
    slots = {}
    for n, source in [(2, "handlers/workspaces.rs"), (6, "run/closeout.rs"),
                      (10, "run/driver/dispatch.rs"), (13, "run/request/candidate/catalog.rs")]:
        row = next(p for p in blind["paths"] if p["path"].endswith(source))
        candidates = [next(g["check"]["name"] for g in blind["groups"] if g["id"] == key)
                      for key in row["suggestions"]]
        target = labels[n-1][2]
        slots[n] = candidates.index(target) + 1 if target in candidates else None
    print(json.dumps(dict(cold=round(cold, 2), warm=round(warm, 2), selectors=len(observed),
                          roles=collections.Counter(p["role"] for p in unmapped),
                          recommended=sum(bool(p["suggestions"]) for p in unmapped),
                          production_only=slots,
                          state_bytes=sum(p.stat().st_size for p in (tmp/"private").rglob("*") if p.is_file()))),
          flush=True)
    assert all(slots.values()), slots

    results = []
    controls = []
    for case in HISTORY.splitlines():
        commit, source, expected = case.split()
        checkout(commit)
        source = "crates/" + source
        baseline = json.loads(cli("impact", source))["advisory"]["test_candidates"]
        start = time.monotonic()
        current = json.loads(cli("discover", "--path", source, "--base", "HEAD^"))
        elapsed = round(time.monotonic() - start, 2)
        hits = [g["check"]["name"].split("::")[-1] for g in current["groups"]]
        assert len(hits) <= 2
        rank = hits.index(expected)+1 if expected in hits else None
        results.append(bool(rank))
        control = json.loads(cli("discover", "--path", source, "--base", "HEAD^",
                                 "--production-only"))
        candidates = [g["check"]["name"].split("::")[-1] for g in control["groups"]]
        no_bonus = candidates.index(expected)+1 if expected in candidates else None
        controls.append(bool(no_bonus))
        original = [x.split("#")[-1].split("::")[-1] for x in baseline]
        print(json.dumps(dict(commit=commit, original=len(original),
                              position=original.index(expected)+1 if expected in original else None,
                              seconds=elapsed, rank=rank, no_bonus=no_bonus, suggested=hits)), flush=True)
    print(f"Single-label top-2 hits: {sum(results)}/{len(results)}, "
          f"without changed-test bonus: {sum(controls)}/{len(controls)}")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable Python assertions")
    with tempfile.TemporaryDirectory() as directory:
        evaluate(Path(directory))
