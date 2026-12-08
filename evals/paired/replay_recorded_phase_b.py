"""Replay the historical phase B provider replies without any network requests."""

import argparse
import json
import os
from pathlib import Path
import re
import time

import phase_a as api
import phase_b as b
from replay_stage_c import reply_for_sse
from shared import command, file_hash, read_json, write_json


ARCHIVE_MANIFEST = "9d2ffc447b1b7a550159bb608c7a7c42c024d2326a91d6418b6438735f4c6192"
ARCHIVE_SUMMARY = "3305a596b72fd13246c8a4cf8c7d24eda503ad3dc0d8358c721c446784384582"


def fixture_answer(files):
    patterns = {
        "early": ("generated/part-01.idx", r"ACTIVE BASE region=(\w+) quantity=(\d+)"),
        "middle": ("generated/part-05.idx", r"ACTIVE MULTIPLIER factor=(\d+)"),
        "late": ("generated/part-09.idx", r"ACTIVE ADJUSTMENT delta=(\d+)"),
    }
    anchors, groups = {}, []
    for label, (name, pattern) in patterns.items():
        rows = re.findall(f"(?m)^({pattern})$", files[name])
        (anchor, *values), = rows
        anchors[label] = anchor
        groups.extend(values)
    region, base, factor, adjustment = groups
    base, factor, adjustment = map(int, (base, factor, adjustment))
    return anchors, {"region": region, "factor": factor, "adjustment": adjustment,
                     "result": base * factor + adjustment}


def restore_fixture(source, destination, model, recovery=False):
    fixture = read_json(source / "fixture.json")
    if fixture["model"] != model:
        raise ValueError("Recorded fixture has a different model.")
    if recovery:
        names = ["src/lib.rs", *(f"generated/work-{i}.idx" for i in range(5))]
        criterion = ("threshold", b.CHECK)
    else:
        names = [f"generated/part-{i:02}.idx" for i in range(1, 10)]
        criterion = ("fixture-present", ["/bin/test", "-f", "generated/part-09.idx"])
    task = fixture["task"]
    if (fixture["seed_paths"] != names or task["allowed_commands"]
            or [(check["id"], check["argv"]) for check in task["acceptance_criteria"]] != [criterion]):
        raise ValueError("Recorded fixture changed its file scope or verification command.")
    files = {name: command(["/usr/bin/git", "show", f"HEAD:{name}"], source / "repo").stdout.decode()
             for name in names}
    if recovery:
        if files["src/lib.rs"] != b.SOURCE or (source / "previous-source").read_text() != b.STALE:
            raise ValueError("Recorded source versions disagree with the recovery fixture.")
        fixture.update(resume=False, stop_after_write=True, steps=1, tools=1)
    anchors, expected = ({}, {}) if recovery else fixture_answer(files)
    case = b.Case(destination, model, fixture, anchors, expected)
    case.prepare(files)
    if recovery:
        (destination / "previous-source").write_text(b.STALE)
    return case


class ArchivedTrial(b.Trial):
    def __init__(self, binding, archive, rows, output, driver):
        self.archive = archive
        self.recorded = {row["step"]: row for row in rows}
        self.proofs = []
        super().__init__(binding, b.Gate(binding, {currency: api.D(0) for currency in b.CURRENCY_CAP}),
                         output, driver, time.monotonic() + 240, self.recorded_response)

    def recorded_response(self, binding, _body, destination, _remaining):
        step = destination.stem
        prior = self.recorded[step]
        request = self.archive / f"{step}.request.json"
        if file_hash(request) != prior["request_sha256"]:
            raise ValueError("Archived request differs from its original receipt.")
        raw_path = self.archive / f"{step}.sse"
        data = raw_path.read_bytes()
        reply, _, elapsed = reply_for_sse(binding, destination, data)
        usage = api.usage_from(binding, reply.raw_usage)
        if not reply.terminal or not prior["terminal"] or usage is None or reply.model != prior["provider_model"]:
            raise ValueError("Archived reply lacks complete usage or model identity.")
        if (usage.input, usage.output, usage.read, usage.write) != tuple(prior[key] for key in (
            "input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens"
        )):
            raise ValueError("Archived reply and original usage receipt differ.")
        return reply, prior["http_status"], elapsed

    def exchange(self, case, step, packet, events):
        result = super().exchange(case, step, packet, events)
        if result["error"]:
            raise b.Rejected(result["error"]["message"])
        wire_key = "sse" if self.binding.responses else "messages_sse"
        frame = (self.folder / f"{step}.sse").read_bytes()
        proof = self.rows[-1]
        self.proofs.append({
            "step": step, "original_request_sha256": self.recorded[step]["request_sha256"],
            "replayed_request_sha256": proof["request_sha256"], "archived_reply_sha256": api.digest(frame),
            "historical_usage": {key: proof[key] for key in
                                 ("input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens")},
            "local_reserved_input": proof["reserved_input"], "anchor_wire_fractions": proof["marker_wire_fractions"],
        })
        return {wire_key: frame.decode(), "usage": result["usage"], "cache_usage": result["cache_usage"]}


def confirm_run_usage(events, receipts):
    finished = [event for event in events if event["kind"] == "model_finished"]
    if len(finished) != len(receipts):
        raise ValueError("Rust ledger does not account for each recorded model reply.")
    for event, receipt in zip(finished, receipts, strict=True):
        usage = receipt["historical_usage"]
        if (event.get("error") is not None
                or event.get("usage") != {key: usage[key] for key in ("input_tokens", "output_tokens")}
                or event.get("cache_usage") != {
                    "read_tokens": usage["cache_read_tokens"], "written_tokens": usage["cache_write_tokens"],
                }):
            raise ValueError("Rust ledger disagrees with the historical usage.")


def replay_binding(driver, archive, output, binding, rows):
    output.mkdir(mode=0o700)
    trial = ArchivedTrial(binding, archive, rows, output, driver)
    completed = []
    for step, directory in (("B1", "medium"), ("B2", "near")):
        if step not in trial.recorded:
            continue
        fixture = restore_fixture(archive / directory, output / directory, binding.model)
        status, events, report = trial.drive(fixture, (step,))
        if status or not report or report["outcome"] != "completed":
            raise ValueError(f"{binding.model} {step}: current Rust replay did not complete.")
        confirm_run_usage(events, trial.proofs[-1:])
        completed.append(step)

    case = restore_fixture(archive / "recovery", output / "recovery", binding.model, recovery=True)
    status, events, _ = trial.drive(case, ("B3",))
    if status != 86 or (case.repo / "src/lib.rs").read_text() != b.EXPECTED:
        raise ValueError(f"{binding.model}: no durable write before the interruption.")
    case.fixture.update(resume=True, stop_after_write=False, steps=2, tools=1)
    case.write()
    status, resumed, report = trial.drive(case, ("B4", "B5"))
    confirm_run_usage(events + resumed, trial.proofs[-3:])
    recovery = b.independently_verify(case, events, resumed, report)
    if status or recovery["actual_writes"] != 1 or recovery["outcome"] != "completed" or not all(
        recovery[key] for key in ("exact_file", "changed_only_target", "proof_matches_final_snapshot",
                                  "interrupted_previous_run")
    ):
        raise ValueError(f"{binding.model}: interrupted replay did not pass independent verification.")
    return {"model": binding.model, "completed_context_steps": completed, "recovery": recovery,
            "rust_ledger_usage_matches": True, "requests": trial.proofs}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("archive", "driver", "output"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    args = parser.parse_args()
    archive, driver, output = (path.resolve() for path in (args.archive, args.driver, args.output))
    if output.is_relative_to(archive) or not driver.is_file():
        parser.error("Use a sealed driver and a separate replay output directory.")
    if file_hash(archive / "manifest.json") != ARCHIVE_MANIFEST or file_hash(archive / "summary.json") != ARCHIVE_SUMMARY:
        parser.error("Expected the recorded 2026-12-06 phase B manifest and summary.")
    os.umask(0o077)
    output.mkdir(mode=0o700)
    driver_sha = file_hash(driver)
    history = {row["model"]: row["requests"] for row in read_json(archive / "summary.json")["models"]}
    # The archive is used only as Fake transport. No credentials or send() are required.
    runs = [replay_binding(driver, archive / binding.model, output / binding.model, binding, history[binding.model])
            for binding in api.BINDINGS]
    if file_hash(driver) != driver_sha:
        raise ValueError("Replay driver changed during the comparison.")
    write_json(output / "summary.json", {
        "archive_manifest_sha256": ARCHIVE_MANIFEST, "archive_summary_sha256": ARCHIVE_SUMMARY,
        "driver_sha256": driver_sha, "model_service_requests": 0, "runs": runs,
    })
    print(f"Replayed {sum(len(run['requests']) for run in runs)} recorded replies locally.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
