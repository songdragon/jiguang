"""Launch a registered verification in one sandbox outside the candidate process."""

import json
from pathlib import Path
import subprocess
import time

import phase_a as api
import phase_c as phase
from shared import command, file_hash, git, read_json


def track_public_overlay(repo, probe):
    """Put the verified public fixture into the input snapshot and base diff."""
    relative = probe.relative_to(repo)
    git(repo, "add", "-f", "--", str(relative))
    command(
        ["env", "GIT_AUTHOR_DATE=2000-01-01T00:00:00Z", "GIT_COMMITTER_DATE=2000-01-01T00:00:00Z",
         "git", "-c", "user.name=Paired Eval", "-c", "user.email=eval@example.invalid",
         "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null",
         "commit", "-qm", "Frozen public verification fixture"],
        repo,
    )


def registered_check(packet, events, checks):
    if set(packet) != {"execution_id", "criterion_id", "snapshot", "timeout_ms"}:
        raise ValueError("Invalid isolated verification request.")
    if not events or events[-1]["kind"] != "tool_started":
        raise ValueError("No current verification intent.")
    intent = events[-1]["intent"]
    criterion = packet["criterion_id"]
    if (intent["effect"] != "command" or intent["execution_id"] != packet["execution_id"]
            or intent["call"] != {"tool": "verify", "criterion_id": criterion}):
        raise ValueError("Verification request does not match its recorded intent.")
    check = checks.get(criterion)
    if not check:
        raise ValueError("The requested verification is outside the frozen registry.")
    return check


def require_matching_proof(reply, request, check, revision):
    if reply.get("execution_id") != request["execution_id"]:
        raise ValueError("Verification receipt belongs to a different execution.")
    result = reply["result"]
    proof = result.get("verification_evidence")
    if proof is None and result["status"] != "ok":
        return
    if (not proof or proof.get("legacy") or proof["task_revision"] != revision
            or proof["criterion_id"] != check["id"] or proof["argv"] != check["argv"]
            or proof["before"] != request["snapshot"]
            or proof.get("isolated_input") != request["snapshot"]):
        raise ValueError("Verification proof is not bound to the registered check and snapshot.")


class VerificationBroker:
    def __init__(self, root, driver, setup, protected, private_inputs):
        self.root = root
        self.driver = driver
        self.env = phase.environment(root, setup)
        self.protected = protected
        self.case_path = root / "case.json"
        self.case_hash = file_hash(self.case_path)
        self.task = read_json(self.case_path)["task"]
        self.checks = {item["id"]: item for item in self.task["acceptance_criteria"]}
        self.private_roots = sorted({str(Path.home().resolve()), str(setup["private_root"]),
                                     *(str(path) for path in private_inputs)})
        self.readable_roots = [str(setup[name]) for name in ("toolchain", "registry")]
        self.started = set()

    def exchange(self, packet, events, deadline):
        check = registered_check(packet, events, self.checks)
        key = packet["execution_id"]
        if key in self.started:
            raise ValueError("Verification execution was already dispatched.")
        if file_hash(self.case_path) != self.case_hash or any(
            file_hash(path) != digest for path, digest in self.protected.items()
        ):
            raise ValueError("Frozen verification inputs changed.")
        limit = packet["timeout_ms"]
        remaining = int((deadline-time.monotonic()) * 1000)
        if type(limit) is not int or min(remaining, limit) <= 0:
            raise ValueError("Verification has no remaining execution budget.")
        bounded = min(limit, remaining, 240_000)
        job = {"check": dict(packet, timeout_ms=bounded), "private_roots": self.private_roots,
               "readable_roots": self.readable_roots}
        self.started.add(key)
        sequence = len(self.started)
        result = subprocess.run(
            [str(self.driver), str(self.root), "--verify-only"], env=self.env,
            input=api.wire(job) + b"\n", capture_output=True, timeout=bounded / 1000 + 10,
        )
        (self.root / f"verify-{sequence:02d}.stderr").write_bytes(result.stderr)
        if result.returncode != 0:
            raise ValueError("The trusted verification process did not settle.")
        reply = json.loads(result.stdout)
        require_matching_proof(reply, packet, check, self.task["revision"])
        (self.root / f"verify-{sequence:02d}.json").write_bytes(api.wire(reply) + b"\n")
        return reply
