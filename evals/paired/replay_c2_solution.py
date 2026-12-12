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
from offline_c2_wire import MODELS, OfflineArm, inspect_native_history, recorded_reply
import metered_c2
from phase_c_solution import CAP, FROZEN_SHA256, LIMITS, PROFILE, load_freeze
from replay_c2_change_plan import tools
from replay_stage_c import decode, reply_for_sse, synthetic_sse
from shadow_meter import RustRequestMeter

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


def deferred_proposal(arm, references, faulty):
    refs = source(arm, references)
    projection_step = step("projection", EVENT, [EVENT, PROJECTION], refs,
                           "Project measured and unknown usage by Run.",
                           "Public accounting tests verify empty totals and known zero.")
    cli_paths = [COMMANDS, MAIN, TEST]
    if not faulty:
        cli_paths.extend([WORKSPACE, SQLITE])
    cli_step = step("cli", COMMANDS, cli_paths, [], "Expose a read-only budget report.",
                    "Public tests show the report does not create workspace state.")
    return ("submit_solution", {"solution": {"problem": PROBLEM, "evidence": refs,
            "approach": {"flow": "Project events in core and expose the result through a read-only CLI.",
                         "invariants": ["Attribute each receipt once.", "The report only reads committed events."],
                         "failure_handling": "Keep missing usage and measured totals separate."},
            "steps": [projection_step, cli_step]}})


def continuation(arm, wire, index, actions):
    repo = arm.root / "repo"
    yield tools(index(), *reads(repo, actions["core"]))
    adaptive = actions.get("adaptive", False)
    cli_references = actions["initial_cli"] + ([] if actions["faulty"] else actions["extra_cli"])
    if not adaptive:
        yield tools(index(), *reads(repo, actions["initial_cli"]))
        if not actions["faulty"]:
            yield tools(index(), *reads(repo, actions["extra_cli"]))
    assert "submit_solution" in next_wire(wire)
    if adaptive:
        yield tools(index(), deferred_proposal(arm, actions["core"], actions["faulty"]))
    else:
        yield tools(index(), proposal(arm, actions["core"] + cli_references, False, actions["faulty"]))
    assert "Current step projection" in next_wire(wire)
    yield tools(index(), *projection(repo, not actions["faulty"]))
    if not actions["faulty"]:
        assert "inpt_tokens" in next_wire(wire)
        current = (repo / PROJECTION).read_text()
        if adaptive:
            yield tools(index(), *reads(repo, [(PROJECTION, "usage.inpt_tokens")]))
        yield tools(index(), *patch(repo, {PROJECTION: current.replace("usage.inpt_tokens", "usage.input_tokens", 1)}))
    assert "Current step cli" in next_wire(wire)
    if adaptive:
        assert "Step handoff" in next_wire(wire) and "source_excerpt" in next_wire(wire)
        yield tools(index(), ("read_file", {"path": MAIN, "start_line": 1, "end_line": 200}),
                    *reads(repo, cli_references))
        yield tools(index(), ("read_file", {"path": MAIN, "start_line": 200, "end_line": 340}),
                    ("read_file", {"path": PROJECTION, "start_line": 1, "end_line": 100}))
    command_baseline = (repo / COMMANDS).read_text()
    yield tools(index(), *cli(repo, command_baseline, actions["faulty"], False))
    if actions["faulty"]:
        assert "budget query created task state" in next_wire(wire)
        yield tools(index(), *reads(repo, [(COMMANDS, "async fn dispatch_with_control"),
                                         (MAIN, "Status {")] + actions["extra_cli"]))
        yield tools(index(), proposal(arm, actions["initial_cli"] + actions["extra_cli"], True, False))
        assert "version 2" in next_wire(wire)
        if adaptive:
            assert "Step handoff" in next_wire(wire) and "checked_snapshot" in next_wire(wire)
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


def run_arm(scenario, config, driver, out, model=None, context_window=None, resume_model=None,
            task_token_budget=None, metered_preflight=False, adaptive=False, meter=None):
    case = config["cases"]["C2"]
    setup = judge.setup_from(config)
    fixture = frozen_fixture(config)
    if model:
        fixture.update(model=model, context_window_tokens=context_window)
    if task_token_budget is not None:
        fixture["tokens"] = task_token_budget
    if metered_preflight:
        fixture = metered_c2.fixture(config, MODELS[model])
    if adaptive:
        fixture["profile"] = "adaptive"
    if meter is not None:
        fixture["coding_requests"] = True
        fixture["task_token_limits"] = phase.directional_token_limits(metered_c2.LIMITS)
    root = out / scenario
    phase.initialize(root, Path(case["source"]), fixture)
    wire = {}
    paused = False
    count = iter(range(1, LIMITS["steps"] + 1))
    actions = {"core": [(EVENT, "pub enum Event"), (MODEL, "pub struct Usage")],
               "initial_cli": [(COMMANDS, "async fn dispatch_with_control"), (MAIN, "Status {")],
               "extra_cli": [(WORKSPACE, "pub fn discover("), (SQLITE, "pub fn open(")],
               "faulty": scenario == REVISE, "adaptive": adaptive}

    def fake(binding, request, destination, _remaining):
        wire["current"] = request.decode()
        return reply_for_sse(binding, destination, next(script))

    def offline(request):
        nonlocal paused
        wire["current"] = request
        if resume_model and not paused and "Current step cli" in request:
            paused = True
            return tools(next(count), ("request_input", {"message": "Save the accepted projection and continue on the other model."}))
        return next(script)

    deadline = time.monotonic() + LIMITS["seconds"]
    native_sizes = []

    def metered_reply(binding, payload, destination, _remaining):
        body = json.loads(payload)
        native_sizes.append(inspect_native_history(body, binding))
        staged = offline(payload.decode())
        # Translate the dynamic engineering fixture into this arm's native protocol.
        blocks = decode(phase.BINDING, staged).output
        if meter is not None:
            assert body["thinking"] == {"type": "enabled"} and body["output_config"] == {"effort": "high"}
        input_tokens = len(payload) // 2
        if meter is not None:
            input_tokens = min(input_tokens, gate.pending[0] * 85 // 100)
        usage = {"input_tokens": input_tokens, "output_tokens": 64}
        data = recorded_reply(binding, blocks, len(native_sizes), usage,
                              meter is not None or binding.model == "deepseek-flash")
        destination.write_bytes(data)
        return decode(binding, data), 200, .01

    if metered_preflight:
        binding = MODELS[model]
        # Deliberately injected local transport. No provider connection or key.
        if meter is None:
            gate = metered_c2.Gate(binding, api.D("100"), metered_c2.LIMITS)
        else:
            cap = {"CNY": api.D("12"), "USD": api.D("0.80")}[binding.currency]
            gate = phase.Gate(metered_c2.LIMITS, {"held_and_spent": api.D(0)}, currency_cap=cap,
                              high_reasoning=True, binding=binding, meter=meter)
        arm = phase.Arm("C2", scenario, root, metered_c2.LIMITS, gate, deadline,
                        transport=metered_reply, binding=binding)
    elif model:
        arm = OfflineArm(scenario, root, MODELS[model], LIMITS, deadline, offline)
    else:
        arm = phase.Arm("C2", scenario, root, LIMITS,
                        phase.Gate(LIMITS, {"held_and_spent": api.D(0)}, currency_cap=CAP), deadline, fake)
    script = continuation(arm, wire, lambda: next(count), actions)
    if model:
        script = with_argument_recovery(script, arm, wire, count)
    report, exit_code = phase.drive(arm, driver, setup)
    if resume_model:
        assert paused and exit_code == 0 and report["outcome"] == "needs_input"
        assert report["workspace_snapshot"] and report["verified_checks"]
        arm.binding = MODELS[resume_model]
        api.save_json(root / "case.json", dict(fixture, model=resume_model))
        report, exit_code = phase.drive(arm, driver, setup, ("--resume-ledger",))
    patch_bytes = judge.capture_patch(root / "repo", "C2")
    (root / "candidate.patch").write_bytes(patch_bytes)
    assert exit_code == 0 and report is not None, (scenario, exit_code, arm.stop)
    assert report["outcome"] == "completed", (scenario, report, arm.stop)
    trace = attest(arm, scenario)
    assert trace["path_confirmed"], (scenario, trace)
    if metered_preflight:
        assert len(native_sizes) == gate.attempts and gate.pending is None
        if meter is not None:
            assert any(pairs and signed for pairs, signed in native_sizes)
            assert all(row["terminal"] and row["request_sha256"] for row in arm.receipts)
        for row, (pairs, reasoning) in zip(arm.receipts, native_sizes, strict=True):
            row.update(request=row["attempt"], input_estimate=row["input_estimated"],
                       native_pairs=pairs, native_reasoning_blocks=reasoning)
        trace["metered"] = {"requests": gate.attempts, "input": gate.input,
                            "output": gate.output, "fee_upper_bound": str(gate.cost),
                            "currency": binding.currency, "high_reasoning": meter is not None}
    if model:
        trace.update(attest_model(arm, model, context_window, resume_model, fixture["profile"]))
    if adaptive:
        trace["profile"] = "adaptive"
        reads_seen = {(call["path"], call.get("start_line"), call.get("end_line"))
                      for intent, result in finished(arm) for call in (intent["call"],)
                      if call["tool"] == "read_file" and result["status"] == "ok"}
        handoff_ranges = [(MAIN, 1, 200), (MAIN, 200, 340), (PROJECTION, 1, 100)]
        assert set(handoff_ranges) <= reads_seen, reads_seen
        trace["handoff_read_ranges"] = handoff_ranges
        projection = [row for row in trace["checks"] if row["check"] == "authorized-workspace-tests"]
        assert projection and projection[0]["status"] == "ok"
    if task_token_budget is not None:
        trace["task_budget"] = attest_task_budget(arm.events, task_token_budget)
    grade = judge.grade("C2", config, judge.private_grading_root(config, "C2", scenario), patch_bytes)
    result = {"scenario": scenario, "outcome": report["outcome"], "requests": len(arm.receipts),
              "independent": grade, "patch_sha256": api.digest(patch_bytes), **trace}
    api.save_json(root / "result.json", result)
    return result


def with_argument_recovery(script, arm, wire, count):
    yield tools(next(count), ("read_file", {"path": EVENT, "start_line": 60, "end_line": 1}))
    rejection, = [event for event in arm.events if event.get("tool_rejection")]
    call, = rejection["tool_rejection"]["batch"]["calls"]
    assert any(issue["field"] == "end_line" for issue in call["diagnostics"])
    assert "end_line" in wire["current"] and "invalid_range" in wire["current"]
    yield from script


def attest_model(arm, model, context_window, resume_model, profile):
    windows = [event["checkpoint"] for event in arm.events if event["kind"] == "context_checkpointed"]
    starts = [event for event in arm.events if event["kind"] == "model_started"]
    runs = [event["run"] for event in arm.events if event["kind"] == "run_started"]
    assert [run["model"]["model"] for run in runs] == [model] + ([resume_model] if resume_model else [])
    assert all(run["profile"] == profile for run in runs)
    policies = {run["id"]: run["budget"]["model_policy"] for run in runs}
    for start in starts:
        budget = start["token_reservation"]
        window = policies[start["run_id"]]["window"]
        input_tokens = budget["input"]["tokens"]
        output_tokens = budget["output_tokens"]
        assert input_tokens <= (window["input_tokens"] or window["context_tokens"])
        assert output_tokens <= (window["output_tokens"] or window["context_tokens"])
        assert input_tokens + output_tokens <= window["context_tokens"]
    assert starts[1].get("tool_recovery_batch")
    assert all(row["native_pairs"] > 0 for row in arm.receipts if row["request"] == 2)
    if model != "glm-5.4":
        assert max(row["native_reasoning_blocks"] for row in arm.receipts) > 0
    if context_window:
        assert windows
    if resume_model:
        assert runs[1]["resumed_from"] == runs[0]["id"]
        resumed = next(row for row in arm.receipts if row["model"] == resume_model)
        assert resumed["native_pairs"] == 0 and resumed["native_reasoning_blocks"] == 0
    return {"model": model, "resumed_model": resume_model,
            "policies": [run["budget"]["model_policy"] for run in runs],
            "checkpoints": len(windows), "argument_recovery": True,
            "max_input_estimate": max(row["input_estimate"] for row in arm.receipts),
            "max_native_pairs": max(row["native_pairs"] for row in arm.receipts),
            "max_reasoning_blocks": max(row["native_reasoning_blocks"] for row in arm.receipts)}


def attest_task_budget(events, limit):
    spent = 0
    peak_reserved_total = 0
    checkpoints = []
    for event in events:
        kind = event["kind"]
        if kind == "run_started":
            assert event["run"]["budget"]["task_tokens"] == limit
        elif kind == "model_started":
            reservation = event["token_reservation"]
            total = spent + reservation["input"]["tokens"] + reservation["output_tokens"]
            assert total <= limit
            peak_reserved_total = max(peak_reserved_total, total)
        elif kind == "model_finished":
            usage = event["usage"]
            assert usage is not None
            spent += usage["input_tokens"] + usage["output_tokens"]
            assert spent <= limit
        elif kind == "context_checkpointed":
            checkpoints.append(event["checkpoint"]["reason"])
    assert {"task_token_budget", "task_continuation_budget"}.intersection(checkpoints)
    return {"limit": limit, "accounted": spent, "peak_reserved_total": peak_reserved_total,
            "checkpoint_reasons": checkpoints}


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
    parser.add_argument("--models", nargs="+", choices=tuple(MODELS))
    parser.add_argument("--context-window-tokens", type=int)
    parser.add_argument("--task-token-budget", type=int)
    parser.add_argument("--metered-preflight", action="store_true")
    parser.add_argument("--request-meter", type=Path,
                        help="Check the official high-reasoning Messages request with the original offline proxy admission.")
    parser.add_argument("--adaptive", action="store_true",
                        help="Use the adaptive harness and bind the second step only when active.")
    parser.add_argument("--scenario", choices=(GOOD, REVISE))
    parser.add_argument("--resume-model", choices=tuple(MODELS))
    args = parser.parse_args()
    if args.request_meter and (not args.adaptive or not args.metered_preflight
                               or not args.models or "gpt-6.2-sol" in args.models):
        parser.error("The original high-reasoning proxy is available for adaptive Messages offline only.")
    meter = None
    if args.request_meter:
        executable = args.request_meter.resolve(strict=True)
        meter = RustRequestMeter(executable, api.digest(executable.read_bytes()))
    if args.adaptive and (args.resume_model or args.archived_opening):
        parser.error("Use the historical profile for archived opening or cross-model fixtures.")
    if args.archived_opening and args.models:
        parser.error("The archived opening uses only the pinned GLM transport.")
    if args.context_window_tokens and not args.models:
        parser.error("Select the models when using the offline pressure window.")
    if args.task_token_budget is not None and (not args.models or args.task_token_budget <= 0):
        parser.error("The offline task token budget must be positive and requires model selection.")
    if args.metered_preflight and (not args.models or args.resume_model or args.context_window_tokens
                                 or args.task_token_budget is not None):
        parser.error("Metered preflight uses the real plan's model bindings and limits.")
    if args.models and len(set(args.models)) != len(args.models):
        parser.error("Each offline model can be selected once.")
    if args.resume_model and (not args.models or len(args.models) != 1 or args.resume_model in args.models):
        parser.error("Select one different starting model for the offline switch.")
    driver, out = args.driver.resolve(strict=True), args.output.resolve()
    os.umask(0o077)
    config = load_freeze(args.freeze)
    if out.parent != judge.setup_from(config)["private_root"].resolve():
        parser.error("Use the pinned private directory outside the candidate's Cargo workspace.")
    out.mkdir(mode=0o700)
    # Match the serialized funded runner and avoid racing time-sensitive workspace tests.
    with ThreadPoolExecutor(max_workers=1 if args.metered_preflight else 3) as workers:
        cases = (args.scenario,) if args.scenario else (GOOD, REVISE)
        if args.models:
            tasks = [workers.submit(run_arm, case, config, driver, out / model, model,
                                    args.context_window_tokens, args.resume_model, args.task_token_budget,
                                    args.metered_preflight, args.adaptive, meter)
                     for model in args.models for case in cases]
        else:
            tasks = [workers.submit(run_arm, case, config, driver, out, adaptive=args.adaptive)
                     for case in cases]
        replay = (workers.submit(replay_archived_opening, args.archived_opening.resolve(), config, driver, out)
                  if args.archived_opening else None)
        runs = [task.result() for task in tasks]
        archived = replay.result() if replay else None
    report = {"remote_requests": 0, "freeze_sha256": FROZEN_SHA256,
              "driver_sha256": api.digest(driver.read_bytes()), "runs": runs}
    if archived:
        report["archived_opening"] = archived
    if args.metered_preflight:
        report["metered_preflight"] = True
    api.save_json(out / "summary.json", report)
    return 0 if all(row["independent"]["passed"] for row in runs) else 1


if __name__ == "__main__":
    raise SystemExit(main())
