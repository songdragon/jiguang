"""Network-free transport for the frozen engineering workflow."""

from dataclasses import dataclass, field
from collections.abc import Callable
import json
from pathlib import Path
import time

import phase_a as api
import phase_c as phase
from replay_stage_c import decode

MODELS = {binding.model: binding for binding in api.BINDINGS}


def sse_frames(frames):
    return b"".join(b"data: " + api.wire(frame) + b"\n\n" for frame in frames)


def recorded_reply(binding, blocks, number, usage, thinking):
    if binding.responses:
        output = [{"type": "reasoning", "id": f"rs_{number}", "summary": [],
                   "encrypted_content": f"offline_reasoning_{number}"}]
        for block in blocks:
            if block["type"] == "tool_use":
                output.append({"type": "function_call", "name": block["name"],
                               "call_id": block["id"], "arguments": api.wire(block["input"]).decode(),
                               "status": "completed"})
            else:
                output.append({"type": "message", "role": "assistant", "status": "completed",
                               "content": [{"type": "output_text", "text": block["text"]}]})
        return sse_frames([{"type": "response.completed", "response": {
            "status": "completed", "model": binding.model,
            "usage": dict(usage, input_tokens_details={"cached_tokens": 0}),
            "output": output,
        }}])

    stop = "tool_use" if any(block["type"] == "tool_use" for block in blocks) else "end_turn"
    if thinking and stop == "tool_use":
        blocks = [{"type": "thinking", "thinking": f"offline reasoning {number}",
                   "signature": f"offline_signature_{number}"}, *blocks]
    headers = {"input_tokens": usage["input_tokens"], "output_tokens": 0,
               "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}
    frames = [{"type": "message_start", "message": {"role": "assistant", "model": binding.model,
               "content": [], "usage": headers}}]
    for index, block in enumerate(blocks):
        frames.extend([{"type": "content_block_start", "index": index, "content_block": block},
                       {"type": "content_block_stop", "index": index}])
    frames.extend([{"type": "message_delta", "delta": {"stop_reason": stop}, "usage": usage},
                   {"type": "message_stop"}])
    return sse_frames(frames)


def inspect_native_history(body, binding):
    if binding.responses:
        blocks = body["input"]
        calls = [block["call_id"] for block in blocks if block.get("type") == "function_call"]
        results = [block["call_id"] for block in blocks if block.get("type") == "function_call_output"]
        reasoning = [block for block in blocks if block.get("encrypted_content", "").startswith("offline_")]
    else:
        blocks = [block for turn in body["messages"] for block in turn["content"]]
        calls = [block["id"] for block in blocks if block["type"] == "tool_use"]
        results = [block["tool_use_id"] for block in blocks if block["type"] == "tool_result"]
        reasoning = [block for block in blocks if block.get("signature", "").startswith("offline_")]
    assert calls == results, (calls, results)
    return len(calls), len(reasoning)


@dataclass
class OfflineArm:
    name: str
    root: Path
    binding: api.Binding
    limits: dict
    deadline: float
    transport: Callable[[str], bytes]
    receipts: list = field(default_factory=list)
    events: list = field(default_factory=list)
    stop: str | None = None
    input: int = 0
    output: int = 0

    def exchange(self, packet):
        body = json.loads(packet["request"])
        binding = self.binding
        if body["model"] != binding.model or body.get("stream") is not True:
            raise phase.ArmLimit("fixture_binding_changed")
        if time.monotonic() >= self.deadline:
            raise phase.ArmLimit("fixture_deadline")
        number = len(self.receipts) + 1
        input_estimate = packet["estimated_input"]
        output_limit = body.get("max_output_tokens" if binding.responses else "max_tokens", 0)
        if (number > self.limits["steps"] or self.input + input_estimate > self.limits["input"]
                or self.output + output_limit > self.limits["output"]
                or not 1 <= output_limit <= self.limits["output_per_request"]):
            raise phase.ArmLimit("fixture_token_or_request_limit")
        pairs, reasoning = inspect_native_history(body, binding)
        (self.root / f"request-{number:02d}.json").write_text(packet["request"])
        blocks = decode(phase.BINDING, self.transport(packet["request"])).output
        phase.check_write_scope("C2", ((block["name"], block["input"]) for block in blocks
                                       if block["type"] == "tool_use"))
        usage = {"input_tokens": input_estimate, "output_tokens": min(64, output_limit)}
        thinking = (body.get("thinking") or {}).get("type") == "enabled"
        data = recorded_reply(binding, blocks, number, usage, thinking)
        replayed = decode(binding, data)
        assert replayed.terminal and replayed.model == binding.model
        actual = api.usage_from(binding, replayed.raw_usage)
        assert actual is not None and actual.input == input_estimate and actual.output == usage["output_tokens"]
        (self.root / f"response-{number:02d}.sse").write_bytes(data)
        self.input += input_estimate
        self.output += actual.output
        self.receipts.append({"request": number, "model": binding.model, "input_estimate": input_estimate,
                              "native_pairs": pairs, "native_reasoning_blocks": reasoning})
        return {"sse": data.decode(), "usage": usage, "cache_usage": {
            "read_tokens": actual.read, "written_tokens": actual.write,
        }}
