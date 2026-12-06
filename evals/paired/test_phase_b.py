"""Network-free B budget guards and production-loop fixture acceptance."""
from pathlib import Path
from tempfile import TemporaryDirectory
import json
import os
import re
import time
import unittest

import phase_b as b
import phase_a as a


def budget(binding=a.BINDINGS[0], pool=None):
    return b.Gate(binding, pool or {"USD": a.D(0), "CNY": a.D(0)})


def request(binding):
    return {"model": binding.model, "stream": True,
            "max_output_tokens" if binding.responses else "max_tokens": 4_000}


class GuardTest(unittest.TestCase):
    def test_aggregate_currency_and_per_model_caps_are_checked_before_network(self):
        gate = budget(pool={"USD": a.D("8.54"), "CNY": a.D(0)})
        with self.assertRaisesRegex(a.StopStage, "currency_cap"):
            gate.admit("B1", request(gate.binding), 250_000)
        self.assertEqual(gate.attempted, [])
        gate = budget(a.BINDINGS[1])
        gate.spent = a.D(".54")
        with self.assertRaisesRegex(a.StopStage, "currency_cap"):
            gate.admit("B1", request(gate.binding), 250_000)
        self.assertEqual(gate.attempted, [])

    def test_per_call_input_output_and_order(self):
        for binding in a.BINDINGS:
            gate = budget(binding)
            with self.assertRaisesRegex(a.StopStage, "per_request_token_cap"):
                gate.admit("B1", request(binding), 272_001)
            with self.assertRaisesRegex(a.StopStage, "unplanned_or_duplicate"):
                gate.admit("B2", request(binding), 900_000)
            body = request(binding)
            body["max_output_tokens" if binding.responses else "max_tokens"] = 4_001
            with self.assertRaisesRegex(a.StopStage, "per_request_token_cap"):
                gate.admit("B1", body, 250_000)
            self.assertEqual(gate.attempted, [])

    def test_unknown_total_blocks_all_subsequent_reservations(self):
        gate = budget()
        gate.admit("B1", request(gate.binding), 250_000)
        with self.assertRaisesRegex(a.StopStage, "missing_total_usage"):
            gate.settle(None, None, None)
        self.assertEqual(gate.attempted, ["B1"])
        self.assertGreater(gate.pool["USD"], 0)
        for step in ["B1", "B2", "B3"]:
            with self.assertRaisesRegex(a.StopStage, "unknown_usage"):
                gate.admit(step, request(gate.binding), 90_000)

    def test_actual_overrun_disables_followup_at_caller(self):
        gate = budget()
        gate.admit("B1", request(gate.binding), 250_000)
        _, _, _, excess = gate.settle(a.Usage(250_001, 4, 0, 0), None, None)
        self.assertTrue(excess)

    def test_json_grade_and_stale_hash_are_strict(self):
        self.assertEqual(b.declared_json("\x60\x60\x60json\n{\"result\":5}\n\x60\x60\x60"), {"result": 5})
        self.assertFalse(b.strict_patch({"edits": [{"path": "src/lib.rs",
            "expected_sha256": a.digest(b.STALE.encode()), "old": b.SOURCE.strip(),
            "new": b.EXPECTED.strip()}]}))


def fake_service(binding, payload, raw, _timeout):
    # The parent never calls the HTTPS sender in this test.
    body = payload.decode()
    if "ACTIVE BASE region=" in body:
        region, base = re.search(r"ACTIVE BASE region=(\w+) quantity=(\d+)", body).groups()
        factor = int(re.search(r"ACTIVE MULTIPLIER factor=(\d+)", body)[1])
        offset = int(re.search(r"ACTIVE ADJUSTMENT delta=(\d+)", body)[1])
        text = json.dumps({"region": region, "factor": factor, "adjustment": offset, "result": int(base) * factor + offset})
        method, args = None, None
    elif raw.name == "B3.sse":
        method = "apply_patch"
        args = {"edits": [{"path":"src/lib.rs", "expected_sha256":a.digest(b.SOURCE.encode()),
                          "old": b.SOURCE.strip(), "new": b.EXPECTED.strip()}]}
    elif raw.name == "B4.sse":
        method, args = "verify", {"criterion_id": "threshold"}
    else:
        method, args, text = None, None, "Verified."
    inp = int(len(payload)*.98)
    usage = {"input_tokens": inp, "output_tokens": 30}
    if binding.responses:
        usage.update(input_tokens_details={"cached_tokens": 0, "cache_write_tokens": 0})
        blocks = ([{"type":"function_call", "name":method,"call_id":f"call_{raw.stem}",
                    "arguments":json.dumps(args),"status":"completed"}] if method else
                  [{"type":"message","content":[{"type":"output_text","text":text}]}])
        stop = "completed"
    else:
        usage.update(cache_read_input_tokens=0, cache_creation_input_tokens=0)
        blocks = ([{"type":"tool_use","name":method,"id":f"toolu_{raw.stem}","input":args}] if method else
                  [{"type":"text","text":text}])
        if method and binding.model == "deepseek-flash":
            blocks.insert(0, {"type":"thinking","thinking":"fake sealed reasoning","signature":"local_signature"})
        stop = "tool_use" if method else "end_turn"
    raw.write_bytes(b"fake")
    return a.Reply(raw_usage=usage, output=blocks, stop=stop, terminal=True, model=binding.model), 200, .01


@unittest.skipUnless(os.environ.get("JG_PHASE_B_DRIVER"), "build and select the fixture driver")
class FullFixtureTest(unittest.TestCase):
    def test_baseline_v2_uses_consistent_tool_specs_on_three_protocol_paths(self):
        driver = Path(os.environ["JG_PHASE_B_DRIVER"])
        with TemporaryDirectory() as temp:
            for binding in a.BINDINGS:
                with self.subTest(model=binding.model):
                    folder = Path(temp, binding.model)
                    folder.mkdir()
                    case = b.recovery_case(folder / "case", binding.model, "jg0228-candidate")
                    case.fixture["profile"] = "baseline-v2"
                    case.write()
                    trial = b.Trial(binding, budget(binding), folder, driver, time.monotonic()+60, fake_service)
                    self.assertEqual(trial.drive(case, ("B3",))[0], 86)
                    payload = json.loads((folder / "B3.request.json").read_bytes())
                    tools = {tool["name"]: tool for tool in payload["tools"]}
                    self.assertEqual(set(tools), {"list_files", "read_file", "search", "read_artifact",
                                                  "apply_patch", "create_file", "request_input", "verify"})
                    self.assertIn("professional software engineer", json.dumps(payload))
                    schema = tools["create_file"].get("parameters") or tools["create_file"]["input_schema"]
                    self.assertEqual(set(schema["required"]), {"path", "contents"})
                    self.assertFalse(schema["additionalProperties"])

    def test_three_official_bindings_run_full_sized_inputs_and_restore_exactly_one_write(self):
        driver = Path(os.environ["JG_PHASE_B_DRIVER"])
        with TemporaryDirectory() as temp:
            pool = {"USD": a.D(0), "CNY": a.D(0)}
            for binding in a.BINDINGS:
                with self.subTest(model=binding.model):
                    root = Path(temp) / binding.model
                    root.mkdir()
                    trial = b.Trial(binding, budget(binding,pool), root, driver, time.monotonic()+600, fake_service)
                    result = b.execute_model(trial, binding.model)
                    self.assertEqual([row["step"] for row in trial.rows], list(b.STEPS), result)
                    self.assertTrue(all(row["result"]=="passed" for row in trial.rows), trial.rows)
                    self.assertEqual(result["B1"], "completed")
                    self.assertEqual(result["B2"], "completed")
                    self.assertTrue(result["B3"]["durable_write"])
                    self.assertTrue(result["B3"]["checkpoints"])
                    proof = result["recovery"]
                    self.assertEqual(proof["outcome"], "completed")
                    self.assertTrue(proof["exact_file"] and proof["changed_only_target"])
                    self.assertTrue(proof["interrupted_previous_run"] and proof["proof_matches_final_snapshot"])
                    self.assertEqual(proof["actual_writes"], 1)
