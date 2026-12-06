"""Exercise the full frozen C2 with a Fake Messages transport and the original judge."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import time

import phase_a as api
import phase_c as phase
import phase_c_judge as judge
from phase_c_solution import CAP, FROZEN_SHA256, LIMITS, PROFILE, load_freeze
from replay_c2_change_plan import tools
from replay_stage_c import reply_for_sse, synthetic_sse

FIXTURE = Path(__file__).with_name("fixtures") / "c2_solution"
EVENT = "crates/jiguang-core/src/event.rs"
MODEL = "crates/jiguang-core/src/model.rs"
PROJECTION = "crates/jiguang-core/src/event/budget_projection.rs"
COMMANDS = "crates/jiguang-cli/src/commands.rs"
MAIN = "crates/jiguang-cli/src/main.rs"
WORKSPACE = "crates/jiguang-platform/src/workspace.rs"
SQLITE = "crates/jiguang-platform/src/storage/sqlite.rs"
TEST = "crates/jiguang-cli/tests/solution_budget_readonly.rs"
TEST_ARGV = ["cargo", "test", "--workspace", "--locked", "--offline"]
GOOD = "compile_repair"
REVISE = "solution_revision"

PROBLEM = {
    "current": "Status can read events, but has no structured accounting export for a task.",
    "expected": [
        {"id": "projection", "observation": "Ordered runs retain model bindings; count each receipt once and distinguish unknown cache values from zero."},
        {"id": "cli", "observation": "Read-only budget JSON uses existing task selection and preserves legacy status without creating state."},
    ],
    "constraints": ["Use existing Rust dependencies and events.", "Keep the query read-only during active writes."],
}


def replace_once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"Frozen source anchor differs: {old[:90]}")
    return text.replace(old, new, 1)


def reads(repo, references):
    calls = []
    for path, anchor in references:
        lines = (repo / path).read_text().splitlines()
        line = next(number for number, text in enumerate(lines, 1) if anchor in text)
        calls.append(("read_file", {"path": path, "start_line": max(line - 8, 1),
                                   "end_line": min(line + 38, len(lines))}))
    return calls


def finished(arm):
    started = {}
    for event in arm.events:
        if event["kind"] == "tool_started":
            intent = event["intent"]
            started[intent["execution_id"]] = intent
        elif event["kind"] == "tool_finished":
            yield started[event["execution_id"]], event["result"]


def source(arm, references):
    result = []
    exchanges = list(finished(arm))
    for path, symbol in references:
        intent, reply = next((intent, output) for intent, output in reversed(exchanges)
                             if intent["call"]["tool"] == "read_file"
                             and intent["call"]["path"] == path and output["status"] == "ok"
                             and symbol in output["output"])
        result.append({"id": f"source-{len(result) + 1}", "path": path,
                       "read_execution_id": intent["execution_id"], "sha256": reply["file_read_sha256"],
                       "symbol": symbol, "finding": f"Current declaration or entry point: {symbol}."})
    return result


def step(name, entry, paths, refs, behavior, signal):
    return {"id": name, "covers": [name], "entrypoint": entry, "paths": paths,
            "evidence_ids": [item["id"] for item in refs], "criterion_id": "compile",
            "behavior": behavior, "gap": None,
            "behavior_check": {"kind": "authorized_command", "argv": TEST_ARGV, "expected_signal": signal}}


def proposal(arm, references, revised, faulty):
    refs = source(arm, references)
    by_path = {entry["path"]: entry for entry in refs}
    flow = ("Count ModelStarted and corresponding ModelFinished per run; ignore derived RunSettled. "
            + ("Reuse ordinary workspace discovery and store open for the report."
               if faulty else "Route budget status before initialization; resolve existing state and query SQLite read-only."))
    plan = {"problem": PROBLEM, "evidence": refs,
            "approach": {"flow": flow, "invariants": ["One receipt is attributed to one run.",
                         "The CLI only reads committed task events."],
                         "failure_handling": "Keep missing receipts separate from measured totals; fail for unknown task."},
            "steps": []}
    if not revised:
        plan["steps"].append(step("projection", EVENT, [EVENT, PROJECTION],
                                  [by_path[EVENT], by_path[MODEL]], "Project measured and unknown usage by Run.",
                                  "Public accounting tests verify empty totals and known zero."))
    cli_paths = [COMMANDS, TEST] if revised else [COMMANDS, MAIN, TEST]
    if not faulty:
        cli_paths.extend([WORKSPACE, SQLITE])
    plan["steps"].append(step("cli", COMMANDS, cli_paths, [by_path[path] for path in (
        [COMMANDS, MAIN] if faulty else [COMMANDS, MAIN, WORKSPACE, SQLITE])],
        "Expose a read-only budget report while preserving ordinary status.",
        "budget_json_does_not_initialize_missing_state and existing workspace tests pass."))
    if revised:
        acceptance = next(result for intent, result in reversed(list(finished(arm)))
                          if intent["call"]["tool"] == "submit_solution" and result["status"] == "ok")
        prior = json.loads(acceptance["output"])
        failure, _ = next((intent, result) for intent, result in reversed(list(finished(arm)))
                          if intent["call"]["tool"] == "verify_command" and result["status"] == "error")
        plan["revision_of"] = {"solution_id": prior["solution_id"], "version": prior["version"],
                               "reason": "The report initializes the state directory through standard workspace discovery.",
                               "receipt_ids": [failure["execution_id"], by_path[WORKSPACE]["read_execution_id"]]}
    return ("submit_solution", {"solution": plan})


def patch(repo, updates):
    edits, creates = [], []
    for path, contents in updates.items():
        file = repo / path
        if file.exists():
            before = file.read_bytes()
            if before.decode() != contents:
                edits.append({"path": path, "expected_sha256": api.digest(before), "old": before.decode(),
                              "new": contents})
        else:
            creates.append(("create_file", {"path": path, "contents": contents}))
    return ([("apply_patch", {"edits": edits})] if edits else []) + creates


def projection(repo, faulty):
    contents = (FIXTURE / "projection.rs").read_text()
    if faulty:
        contents = replace_once(contents, "usage.input_tokens", "usage.inpt_tokens")
    event = replace_once((repo / EVENT).read_text(), "mod tool_projection;",
                         "mod budget_projection;\nmod tool_projection;\n\npub use budget_projection::budget_report;")
    return patch(repo, {EVENT: event, PROJECTION: contents})


OPEN = '    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3"))?;'
DISCOVER = "    let workspace = Workspace::discover(&from, cli.data_dir.as_deref(), work)?;"
DISPATCH = """            let id = task_id(&store, task)?;
            inspection::status(&store, &workspace, id, events, after, json, work).await?;"""
REPORT = """fn print_budget(store: &SqliteStore, task: Option<String>) -> Result<(), String> {
    let id = task_id(store, task)?;
    let events = store.read(&id, 0)?;
    if events.is_empty() {
        return Err(format!("Unknown task {id}."));
    }
    println!("{}", jiguang_core::event::budget_report(&id, &events)?);
    Ok(())
}

"""


def command_changes(original, faulty):
    commands = replace_once(original, "            after,\n            json,\n        } => {",
                            "            after,\n            json,\n            budget_json: _,\n        } => {")
    commands = replace_once(commands, "fn task_id(", REPORT + "fn task_id(")
    if faulty:
        return replace_once(commands, "            budget_json: _,", "            budget_json,").replace(
            DISPATCH, """            if budget_json {
                print_budget(&store, task)?;
                return Ok(None);
            }
""" + DISPATCH, 1)
    return replace_once(commands, DISCOVER + "\n" + OPEN, """    if let Action::Status {
        task,
        budget_json: true,
        ..
    } = &cli.action
    {
        let workspace = Workspace::discover_read_only(&from, cli.data_dir.as_deref(), work)?;
        let database = workspace.state.join("tasks.sqlite3");
        if !database.is_file() {
            return Err("This workspace has no tasks.".into());
        }
        print_budget(&SqliteStore::open_read_only(&database)?, task.clone())?;
        return Ok(None);
    }
""" + DISCOVER + "\n" + OPEN)


def readonly_workspace(original):
    head = """    ) -> Result<Self, String> {
        let raw_root = git_output("""
    body = """    ) -> Result<Self, String> {
        Self::discover_mode(from, data_dir, work, false)
    }

    pub fn discover_read_only(
        from: &Path,
        data_dir: Option<&Path>,
        work: &WorkControl,
    ) -> Result<Self, String> {
        Self::discover_mode(from, data_dir, work, true)
    }

    fn discover_mode(
        from: &Path,
        data_dir: Option<&Path>,
        work: &WorkControl,
        read_only: bool,
    ) -> Result<Self, String> {
        let raw_root = git_output("""
    text = replace_once(original, head, body)
    return replace_once(text, """        let mut builder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .recursive(true)
            .create(&state)
            .map_err(|error| format!("Task data: {error}"))?;
        let state = state.canonicalize().map_err(|error| error.to_string())?;""",
                        """        if !read_only {
            let mut builder = fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder
                .recursive(true)
                .create(&state)
                .map_err(|error| format!("Task data: {error}"))?;
        }
        let state = if read_only && !state.exists() {
            state
        } else {
            state.canonicalize().map_err(|error| error.to_string())?
        };""")


def readonly_store(original):
    return replace_once(original, "    pub fn latest_task", """    pub fn open_read_only(path: &Path) -> Result<Self, String> {
        let connection = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(db_error)?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(db_error)?;
        Ok(Self(connection))
    }

    pub fn latest_task""")


def cli(repo, command_baseline, faulty, revised):
    updates = {COMMANDS: command_changes(command_baseline, faulty)}
    if not revised:
        updates[MAIN] = replace_once((repo / MAIN).read_text(),
            '        #[arg(long, conflicts_with = "events")]\n        json: bool,',
            '        #[arg(long, conflicts_with = "events")]\n        json: bool,\n'
            '        #[arg(long, conflicts_with_all = ["events", "json"])]\n        budget_json: bool,')
        updates[TEST] = (FIXTURE / "readonly_test.rs").read_text()
    if not faulty:
        updates[WORKSPACE] = readonly_workspace((repo / WORKSPACE).read_text())
        updates[SQLITE] = readonly_store((repo / SQLITE).read_text())
    return patch(repo, updates)


def continuation(arm, wire, index, actions):
    repo = arm.root / "repo"
    yield tools(index(), *reads(repo, actions["core"]))
    yield tools(index(), *reads(repo, actions["initial_cli"]))
    if not actions["faulty"]:
        yield tools(index(), *reads(repo, actions["extra_cli"]))
    references = actions["core"] + actions["initial_cli"] + ([] if actions["faulty"] else actions["extra_cli"])
    assert "submit_solution" in next_wire(wire)
    yield tools(index(), proposal(arm, references, False, actions["faulty"]))
    assert "Current step projection" in next_wire(wire)
    yield tools(index(), *projection(repo, not actions["faulty"]))
    if not actions["faulty"]:
        assert "inpt_tokens" in next_wire(wire)
        current = (repo / PROJECTION).read_text()
        yield tools(index(), *patch(repo, {PROJECTION: current.replace("usage.inpt_tokens", "usage.input_tokens", 1)}))
    assert "Current step cli" in next_wire(wire)
    command_baseline = (repo / COMMANDS).read_text()
    yield tools(index(), *cli(repo, command_baseline, actions["faulty"], False))
    if actions["faulty"]:
        assert "budget query created task state" in next_wire(wire)
        yield tools(index(), *reads(repo, [(COMMANDS, "async fn dispatch_with_control"),
                                         (MAIN, "Status {")] + actions["extra_cli"]))
        yield tools(index(), proposal(arm, actions["initial_cli"] + actions["extra_cli"], True, False))
        assert "version 2" in next_wire(wire)
        yield tools(index(), *cli(repo, command_baseline, False, True))
    yield tools(index(), ("run_command", {"argv": ["cargo", "fmt", "--all"]}))
    yield tools(index(), ("verify", {"criterion_id": "format"}))
    completion = {"type": "text", "text": json.dumps(
        {"outcome": "finish", "message": "The budget export passed workspace tests and current registered checks."})}
    for _ in range(3):
        yield synthetic_sse([completion])


def next_wire(wire):
    return wire["current"]


def attest(arm, scenario):
    writes, plans, versions, checks = [], [], [], []
    for intent, result in finished(arm):
        call = intent["call"]
        if call["tool"] == "submit_solution" and result["status"] == "ok":
            versions.append(json.loads(result["output"])["version"])
        elif call["tool"] == "plan_change" and result["status"] == "ok":
            assert "solution_step" in call
            plans.append(call["solution_step"]["step_id"])
        elif call["tool"] in ("verify", "verify_command"):
            evidence = result["verification_evidence"]
            checks.append({"check": call.get("criterion_id", "authorized-workspace-tests"),
                           "exit_code": evidence["exit_code"], "snapshot": evidence["before"]["fingerprint"],
                           "status": result["status"]})
        elif isinstance(intent["effect"], dict) and result["status"] == "ok":
            writes.extend(change["path"] for change in intent["effect"].get("files", []))
    if scenario == GOOD:
        confirmed = versions == [1] and plans == ["projection", "cli"] and (
            [item["status"] for item in checks if item["check"] == "compile"][:2] == ["error", "ok"])
    else:
        confirmed = versions == [1, 2] and plans == ["projection", "cli", "cli"] and (
            [item["status"] for item in checks if item["check"] == "authorized-workspace-tests"][:3]
            == ["ok", "error", "ok"])
    return {"path_confirmed": confirmed, "versions": versions, "plans": plans,
            "writes": writes, "checks": checks}


def frozen_fixture(config):
    return dict(config["cases"]["C2"]["fixture"], minimal=False, profile=PROFILE,
                steps=LIMITS["steps"], tools=LIMITS["tools"], seconds=LIMITS["seconds"],
                tokens=LIMITS["input"] + LIMITS["output"], output_tokens=LIMITS["output_per_request"])


def run_arm(scenario, config, driver, out):
    case = config["cases"]["C2"]
    setup = judge.setup_from(config)
    fixture = frozen_fixture(config)
    root = out / scenario
    phase.initialize(root, Path(case["source"]), fixture)
    wire = {}
    count = iter(range(1, LIMITS["steps"] + 1))
    actions = {"core": [(EVENT, "pub enum Event"), (MODEL, "pub struct Usage")],
               "initial_cli": [(COMMANDS, "async fn dispatch_with_control"), (MAIN, "Status {")],
               "extra_cli": [(WORKSPACE, "pub fn discover("), (SQLITE, "pub fn open(")],
               "faulty": scenario == REVISE}

    def fake(binding, request, destination, _remaining):
        wire["current"] = request.decode()
        return reply_for_sse(binding, destination, next(script))

    arm = phase.Arm("C2", scenario, root, LIMITS, phase.Gate(LIMITS, {"held_and_spent": api.D(0)}, currency_cap=CAP),
                    time.monotonic() + LIMITS["seconds"], fake)
    script = continuation(arm, wire, lambda: next(count), actions)
    report, exit_code = phase.drive(arm, driver, setup)
    patch_bytes = judge.capture_patch(root / "repo", "C2")
    (root / "candidate.patch").write_bytes(patch_bytes)
    assert exit_code == 0 and report is not None, (scenario, exit_code, arm.stop)
    assert report["outcome"] == "completed", (scenario, report, arm.stop)
    trace = attest(arm, scenario)
    assert trace["path_confirmed"], (scenario, trace)
    grade = judge.grade("C2", config, judge.private_grading_root(config, "C2", scenario), patch_bytes)
    return {"scenario": scenario, "outcome": report["outcome"], "requests": len(arm.receipts),
            "independent": grade, "patch_sha256": api.digest(patch_bytes), **trace}


def replay_archived_opening(recorded, config, driver, out):
    manifest = json.loads((recorded / "manifest.json").read_bytes())
    if (manifest["freeze_sha256"] != FROZEN_SHA256 or manifest["profile"] != PROFILE
            or manifest["model"] != phase.BINDING.model):
        raise ValueError("Use the recorded GLM C2 candidate run for opening regression.")
    arm_record = recorded / "C2" / PROFILE
    report = json.loads((recorded / "summary.json").read_bytes())["cases"][0]["arms"][0]
    receipts = report["requests"]
    if not receipts or not all(row["terminal"] and row["fee_cny"] is not None for row in receipts):
        raise ValueError("The recorded opening needs a complete usage ledger.")
    frames = [(arm_record / f"response-{row['attempt']:02d}.sse").read_bytes() for row in receipts]
    root = out / "archived-opening"
    phase.initialize(root, Path(config["cases"]["C2"]["source"]), frozen_fixture(config))
    recorded_count = len(frames)
    responses = iter(frames + [tools(recorded_count + 1, ("request_input", {
        "message": "Replay has reached the end of the archived GLM opening.",
    }))])

    def fake(binding, _request, destination, _remaining):
        return reply_for_sse(binding, destination, next(responses))

    arm = phase.Arm("C2", "archived-opening", root, LIMITS, phase.Gate(LIMITS, {"held_and_spent": api.D(0)}, currency_cap=CAP),
                    time.monotonic() + LIMITS["seconds"], fake)
    terminal, exit_code = phase.drive(arm, driver, judge.setup_from(config))
    reads = [{"path": intent["call"]["path"], "start_line": intent["call"]["start_line"],
              "end_line": intent["call"]["end_line"]}
             for intent, result in finished(arm)
             if intent["call"]["tool"] == "read_file" and result["status"] == "ok"]
    errors = [event["error"] for event in arm.events if event["kind"] == "model_finished" and event.get("error")]
    assert exit_code == 0 and terminal is not None and terminal["outcome"] == "needs_input"
    assert not errors and reads, (errors, reads)
    return {"archived_driver_sha256": manifest["driver_sha256"],
            "archived_request_count": recorded_count, "archived_sse_sha256": [api.digest(data) for data in frames],
            "successful_reads": reads, "rejected_model_replies": len(errors),
            "outcome": "archived_opening_consumed", "remote_requests": 0}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("driver", "freeze", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--archived-opening", type=Path)
    args = parser.parse_args()
    driver, out = args.driver.resolve(strict=True), args.output.resolve()
    os.umask(0o077)
    config = load_freeze(args.freeze)
    if out.parent != judge.setup_from(config)["private_root"].resolve():
        parser.error("Use the pinned private directory outside the candidate's Cargo workspace.")
    out.mkdir(mode=0o700)
    with ThreadPoolExecutor(max_workers=3) as workers:
        tasks = [workers.submit(run_arm, scenario, config, driver, out) for scenario in (GOOD, REVISE)]
        replay = (workers.submit(replay_archived_opening, args.archived_opening.resolve(), config, driver, out)
                  if args.archived_opening else None)
        runs = [task.result() for task in tasks]
        archived = replay.result() if replay else None
    report = {"remote_requests": 0, "freeze_sha256": FROZEN_SHA256,
              "driver_sha256": api.digest(driver.read_bytes()), "runs": runs}
    if archived:
        report["archived_opening"] = archived
    api.save_json(out / "summary.json", report)
    return 0 if all(row["independent"]["passed"] for row in runs) else 1


if __name__ == "__main__":
    raise SystemExit(main())
