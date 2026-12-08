"""Offline budget controls and the shared Fake coding/pairing path."""
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace
import unittest

import phase_a as a
import phase_c as c
import phase_c_judge as j
from replay_stage_c import reply_for_sse, synthetic_sse


class PairReadinessTest(unittest.TestCase):
    def test_rejects_a_mismatched_budget_or_tool_schema(self):
        from replay_pair_readiness import compare_pair

        reference = {
            "model": "gpt-6.2-sol", "arm": "minimal", "profile": "baseline-v2",
            "budget": {"task_tokens": 300_000}, "binding": {"model": "gpt-6.2-sol"},
            "baseline": "same-tree", "grants": [], "task_sha256": "same-task",
            "patch_sha256": "same-patch",
            "common_tools": {name: {"name": name}
                             for name in ("apply_patch", "read_file", "verify")},
        }
        other = dict(reference, arm="jiguang")
        with self.assertRaisesRegex(ValueError, "each loop"):
            compare_pair(reference, dict(reference))
        for key, value in (("budget", {"task_tokens": 26_000}),
                           ("common_tools", {}),
                           ("grants", [["cargo", "fmt"]])):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                compare_pair(reference, dict(other, **{key: value}))
        compare_pair(reference, other)
        self.assertEqual(reference["tool_schema_sha256"], other["tool_schema_sha256"])


class ArchivedReadReplayTest(unittest.TestCase):
    def test_rebind_keeps_range_sha_and_complete_source_lines(self):
        from replay_c2_submission import rebind

        call = {"tool": "read_file", "path": "src/lib.rs", "start_line": 1, "end_line": 10}
        archived = {"status": "ok", "file_read_sha256": "original-sha",
                    "output": "src/lib.rs sha256=original-sha\n1 | fn public() {}\n2 | fn par\n[preview truncated]"}
        current = dict(archived, output="src/lib.rs sha256=original-sha\n1 | fn public() {}\n\n[preview truncated]",
                       file_read_page={"first_line": 1, "last_complete_line": 1, "next_start_line": 2})

        def attempt(read, reply):
            arm = SimpleNamespace(events=[
                {"kind": "tool_started", "intent": {"execution_id": "fresh", "call": read}},
                {"kind": "tool_finished", "execution_id": "fresh", "result": reply},
            ])
            item = {"read_execution_id": "archived", "symbol": "fn public()"}
            rebind({"solution": {"evidence": [item]}}, {"archived": (call, archived)}, arm)
            return item

        for reply in (archived, current):
            self.assertEqual(attempt(call, reply), {"read_execution_id": "fresh", "symbol": "fn public()"})
        for read, reply in (
            (dict(call, path="src/other.rs"), current),
            (dict(call, end_line=9), current),
            (call, dict(current, file_read_sha256="different")),
            (call, dict(current, output=current["output"].replace("public", "private"))),
            (call, dict(current, file_read_page=dict(current["file_read_page"], next_start_line=3))),
            (call, dict(current, file_read_page=None)),
        ):
            with self.subTest(read=read, reply=reply), self.assertRaisesRegex(ValueError, "matching source receipt"):
                attempt(read, reply)


def packet(output=4096):
    return {"model":"glm-5.4","thinking":{"type":"disabled"},"max_tokens":output,"stream":True}


class GateTest(unittest.TestCase):
    def gate(self):
        return c.Gate(c.CASES["C1"],{"held_and_spent":a.D(0)})

    def test_wrong_binding_is_rejected(self):
        for req in (dict(packet(),model="another"),dict(packet(),thinking={"type":"enabled"})):
            gate=self.gate()
            with self.assertRaisesRegex(a.StopStage,"binding_or_thinking_changed"):
                gate.reserve(req,5000)
            self.assertEqual(gate.attempts,0)

    def test_input_output_and_number_hard_caps_are_checked(self):
        for req, estimate, message in [(packet(16_385),5000,"per_request"),(packet(),260_001,"directional")]:
            gate=self.gate()
            with self.assertRaisesRegex(c.ArmLimit,message):
                gate.reserve(req,estimate)
        gate=self.gate()
        gate.output=39_000
        with self.assertRaisesRegex(c.ArmLimit,"directional"):
            gate.reserve(packet(),5_000)
        gate=self.gate()
        gate.attempts=12
        with self.assertRaisesRegex(c.ArmLimit,"per_request"):
            gate.reserve(packet(),5_000)

    def test_cost_guard_does_not_dispatch_at_stage_cap(self):
        gate=self.gate()
        gate.pool["held_and_spent"]=a.D("32.99")
        with self.assertRaisesRegex(a.StopStage,"combined_currency_cap"):
            gate.reserve(packet(),5_000)
        self.assertEqual(gate.attempts,0)

    def test_single_c2_reservation_uses_its_own_currency_cap(self):
        from phase_c_solution import CAP, LIMITS

        pool = {"held_and_spent": a.D("11.99")}
        gate = c.Gate(LIMITS, pool, currency_cap=CAP)
        with self.assertRaisesRegex(a.StopStage, "combined_currency_cap"):
            gate.reserve(packet(1024), 5000)
        self.assertEqual(gate.attempts, 0)
        self.assertEqual(pool["held_and_spent"], a.D("11.99"))

    def test_missing_receipt_prevents_followup_and_preserves_reservation(self):
        gate=self.gate()
        _,(_,_,held)=gate.reserve(packet(),5_000)
        with self.assertRaisesRegex(a.StopStage,"missing_total_usage"):
            gate.settle(None)
        with self.assertRaisesRegex(a.StopStage,"unknown_usage"):
            gate.reserve(packet(),5_000)
        self.assertEqual(gate.pool["held_and_spent"],held)
        self.assertEqual(gate.attempts,1)

    def test_interrupted_stream_does_not_settle_provisional_usage(self):
        attempts=[]
        def interrupted(binding, payload, path, remaining):
            attempts.append(payload)
            reply=a.Reply(model=binding.model,raw_usage={"input_tokens":100,"output_tokens":1})
            return reply,200,.01
        gate=self.gate()
        with TemporaryDirectory() as tmp:
            arm=c.Arm("C1","minimal",Path(tmp),c.CASES["C1"],gate,time.monotonic()+5,interrupted)
            request={"request":json.dumps(packet()),"estimated_input":5000}
            with self.assertRaisesRegex(a.StopStage,"missing_total_usage"):
                arm.exchange(request)
            with self.assertRaisesRegex(a.StopStage,"unknown_usage_reservation_held"):
                arm.exchange(request)
        self.assertEqual(len(attempts),1)
        self.assertEqual(gate.input,0)
        self.assertIsNotNone(gate.pending)

    def test_cache_is_not_charged_at_cold_rate_and_excess_incurs_stop(self):
        gate=self.gate()
        gate.reserve(packet(),5_000)
        billed,_,exceeds=gate.settle(a.Usage(5001,50,4000,None))
        self.assertEqual(billed,a.D(".017408"))
        self.assertTrue(exceeds)

    def test_out_of_scope_mutations_are_not_forwarded_to_tools(self):
        for name, args, reason in [
            ("write_file", {"path":".git/config"}, "outside"),
            ("create_file", {"path":"Cargo.toml"}, "outside"),
            ("apply_patch", {"edits":[{}, {"path":"../escape.rs"}]}, "outside"),
            ("edit_lines", {"version_id":1}, "without_addressable_scope"),
        ]:
            bad={"type":"tool_use","name":name,"id":"blocked_call","input":args}
            reply=a.Reply(model="glm-5.4",output=[bad],terminal=True,stop="tool_use")
            with self.assertRaisesRegex(c.ScopeDenied,reason):
                c.check_response_scope("C2",reply)

    def test_missing_path_reaches_decoder_but_explicit_denied_path_does_not(self):
        def exchange(root, edit):
            block={"type":"tool_use", "id":"call_edit", "name":"apply_patch", "input":{"edits":[edit]}}
            def recorded(binding, payload, path, remaining):
                return reply_for_sse(binding,path,synthetic_sse([block]))
            arm=c.Arm("C1","jiguang",root,c.CASES["C1"],self.gate(),time.monotonic()+5,recorded)
            return arm.exchange({"request":json.dumps(packet()),"estimated_input":5000})
        with TemporaryDirectory() as first, TemporaryDirectory() as second:
            missing=exchange(Path(first),{"old":"a", "new":"b"})
            self.assertIsNone(missing["error"])
            self.assertIn("apply_patch",missing["messages_sse"])
            denied=exchange(Path(second),{"path":".git/config"})
            self.assertIsNone(denied["messages_sse"])
            self.assertEqual(denied["error"]["kind"],"permanent")
        self.assertEqual(missing["usage"],denied["usage"])

    def test_invalid_parameter_json_does_not_mask_terminal_usage(self):
        block={"type":"tool_use","id":"call_bad_json","name":"apply_patch","input":{}}
        stop=b"data: "+a.wire({"type":"content_block_stop","index":0})
        delta=b"data: "+a.wire({"type":"content_block_delta","index":0,
                              "delta":{"type":"input_json_delta","partial_json":"{"}})
        stream=synthetic_sse([block]).replace(stop,delta+b"\n\n"+stop,1)
        with TemporaryDirectory() as temp:
            def recorded(binding, payload, path, remaining):
                return reply_for_sse(binding,path,stream)
            arm=c.Arm("C1","jiguang",Path(temp),c.CASES["C1"],self.gate(),time.monotonic()+5,recorded)
            result=arm.exchange({"request":json.dumps(packet()),"estimated_input":5000})
        self.assertEqual(result["usage"],{"input_tokens":500,"output_tokens":20})
        self.assertEqual(result["messages_sse"],stream.decode())


@unittest.skipUnless(os.environ.get("JG_PHASE_C_CONFIG"),"select frozen baseline fixture to test both loops")
class FakePairTest(unittest.TestCase):
    def test_both_loops_recover_from_a_malformed_batch_and_verify(self):
        config=json.loads(Path(os.environ["JG_PHASE_C_CONFIG"]).read_bytes())
        driver=Path(os.environ["JG_PHASE_C_DRIVER"])
        setup=j.setup_from(config)
        with TemporaryDirectory(prefix="phase-c-fake-pair-") as tmp:
            stage=Path(tmp).resolve()
            for name in ("minimal","jiguang"):
                with self.subTest(loop=name):
                    root=stage/name
                    case=config["cases"]["C1"]
                    lim=c.CASES["C1"]
                    fixture=dict(case["fixture"],minimal=name=="minimal",steps=lim["steps"],
                                 tools=40,seconds=120,tokens=300_000,output_tokens=16_384)
                    c.initialize(root,Path(case["source"]),fixture)
                    relative="src/flask/blueprints.py"
                    old=(root/"repo"/relative).read_bytes()
                    feedback=[]
                    invalid=[("apply_patch", {"edits":[{"expected_sha256":a.digest(old),"old":"x","new":"y"}]}),
                             ("write_file", {"path":"tests/cannot_run.py","contents":"# wrong side effect",
                                             "expected_sha256":None})]
                    plan=iter([
                        invalid,
                        [("write_file",{"path":relative,"contents":old.decode()+"\n# offline fake marker\n",
                                       "expected_sha256":a.digest(old)})],
                        [("verify",{"criterion_id":"python-syntax"})],
                    ])
                    def mock(binding, payload, path, remaining):
                        feedback.append(payload.decode())
                        actions=next(plan,None)
                        if actions:
                            blocks=[{"type":"tool_use","name":call,"input":args,"id":f"call_{len(feedback)}_{n}"}
                                    for n,(call,args) in enumerate(actions)]
                        else:
                            blocks=[{"type":"text","text":"{\"outcome\":\"finish\",\"message\":\"Verified.\"}"}]
                        return reply_for_sse(binding,path,synthetic_sse(blocks))
                    arm=c.Arm("C1",name,root,lim,c.Gate(lim,{"held_and_spent":a.D(0)}),
                              time.monotonic()+75,mock)
                    report,status=c.drive(arm,driver,setup)
                    self.assertEqual(status,0,(root/"driver.stderr").read_text())
                    self.assertEqual(report["outcome"],"completed",report)
                    messages = json.loads(feedback[1])["messages"]
                    results = {block["tool_use_id"]: block for message in messages
                               for block in message["content"] if block["type"] == "tool_result"}
                    self.assertTrue(results["call_1_0"]["is_error"])
                    diagnostic, = json.loads(results["call_1_0"]["content"])["diagnostics"]
                    self.assertEqual(diagnostic["field"], "edits[0].path")
                    self.assertEqual(json.loads(results["call_1_1"]["content"])["status"], "skipped")
                    self.assertFalse((root/"repo"/"tests/cannot_run.py").exists())
                    self.assertEqual(c.event_metrics(arm.events)["writes"],1)
                    self.assertEqual(c.event_metrics(arm.events)["verification_tools"],1)
                    self.assertEqual(j.git(root/"repo","diff","--name-only").decode().strip(),relative)
