"""Run one explicitly authorized GLM-5.4 C2 candidate against the original freeze."""
import argparse
import json
import os
from pathlib import Path
from types import SimpleNamespace

import phase_a as api
import phase_c as phase

FROZEN_SHA256 = "7ec7196ae24fc0ff3140f7f191b71c233457e10828129fb62a5015dfe1fa171e"
PROFILE = "baseline-v4"
CAP = api.D("12.00")
LIMITS = dict(phase.CASES["C2"], arms=(PROFILE,))


def load_freeze(path):
    encoded = path.read_bytes()
    if api.digest(encoded) != FROZEN_SHA256:
        raise ValueError("The original C2 comparison manifest has changed.")
    freeze = json.loads(encoded)
    case = freeze["cases"]["C2"]
    if api.digest(Path(case["source"]).read_bytes()) != case["source_sha256"]:
        raise ValueError("The frozen C2 source archive has changed.")
    # The manifest also names the old candidate's source. Only the immutable
    # C2 data, baseline executable and scoring inputs belong to this freeze.
    pinned = freeze["files_sha256"]
    baseline = Path(freeze["setup"]["baseline_binary"]).resolve()
    score_inputs = {"phase_c_judge.py", "phase_c_cases.py", "c2-task.json"}
    checked = set()
    for name, digest in pinned.items():
        path = Path(name)
        if path.name not in score_inputs and path.resolve() != baseline:
            continue
        if api.digest(path.read_bytes()) != digest:
            raise ValueError(f"A C2 judging input has changed: {path.name}")
        checked.add("baseline" if path.resolve() == baseline else path.name)
    if checked != score_inputs | {"baseline"}:
        raise ValueError("The frozen C2 judge, task and baseline must all be pinned.")
    return freeze


def verify_offline(path, driver_digest):
    data = json.loads(path.read_bytes())
    if (data["freeze_sha256"] != FROZEN_SHA256 or data["driver_sha256"] != driver_digest
            or data["remote_requests"] != 0
            or {row["scenario"] for row in data["runs"]} != {"compile_repair", "solution_revision"}
            or not all(row["outcome"] == "completed" and row["independent"]["passed"]
                       and row["path_confirmed"] for row in data["runs"])):
        raise ValueError("Both offline paths must pass the independent judge on this exact driver.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("freeze", "driver", "offline", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--approved-glm-c2", action="store_true", required=True)
    args = parser.parse_args()
    args.driver = args.driver.resolve(strict=True)
    out = args.output.resolve()
    config = load_freeze(args.freeze)
    if out.parent != Path(config["setup"]["private_root"]).resolve() or out.exists():
        parser.error("Use a new directory in the pinned private root outside the Cargo workspace.")
    driver_digest = api.digest(args.driver.read_bytes())
    verify_offline(args.offline, driver_digest)
    if not os.getenv("GLM_API_KEY", "").strip():
        parser.error("GLM_API_KEY must be available.")
    os.umask(0o077)
    out.mkdir(mode=0o700)
    manifest = {
        "model": phase.BINDING.model, "profile": PROFILE, "freeze_sha256": FROZEN_SHA256,
        "driver_sha256": driver_digest, "offline_sha256": api.digest(args.offline.read_bytes()),
        "max_cny": str(CAP), "cases": {"C2": LIMITS},
    }
    api.save_json(out / "manifest.json", manifest)
    pool = {"held_and_spent": api.D(0)}
    report = {"model": phase.BINDING.model, "cases": [], "stage_stop": None}
    driver_args = SimpleNamespace(driver=args.driver, approved_glm_profile_c=True)
    phase.run_case("C2", LIMITS, driver_args, out, pool, config, report, currency_cap=CAP)
    report["accounted_cny"] = str(pool["held_and_spent"])
    api.save_json(out / "summary.json", report)
    return 0 if report["cases"][0]["arms"][0].get("complete_delivery") else 1


if __name__ == "__main__":
    raise SystemExit(main())
