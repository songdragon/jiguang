import json
import os
from concurrent.futures import ThreadPoolExecutor
from urllib.error import HTTPError
from urllib.request import Request, urlopen

ENDPOINT = "https://open.bigmodel.cn/api/anthropic/v1/messages"
MODEL = "glm-5.4"
TOOL = {
    "name": "lookup_demo",
    "description": "Return a fixed demonstration value.",
    "input_schema": {"type": "object", "properties": {}, "additionalProperties": False},
}
REQUEST_BODY = {
    "model": MODEL,
    "system": "This is a protocol compatibility probe. Use the supplied demonstration tool once.",
    "messages": [{"role": "user", "content": [{"type": "text", "text": "Call lookup_demo now."}]}],
    "tools": [TOOL],
    "max_tokens": 768,
    "stream": True,
}


def probe(mode):
    payload = {**REQUEST_BODY, "thinking": {"type": mode}}
    request = Request(ENDPOINT, method="POST", data=json.dumps(payload).encode(), headers={
        "content-type": "application/json",
        "accept": "text/event-stream",
        "anthropic-version": "2023-06-01",
        "x-api-key": os.environ["GLM_API_KEY"],
    })
    outcome = {"blocks": [], "deltas": [], "usage": {}}
    try:
        with urlopen(request, timeout=30) as response:
            outcome["http_status"] = response.status
            for line in response:
                if not line.startswith(b"data:"):
                    continue
                event = json.loads(line[5:].strip())
                kind = event.get("type")
                if kind == "content_block_start":
                    block = event["content_block"]
                    outcome["blocks"].append({
                        "type": block.get("type"),
                        "signature_present": bool(block.get("signature")),
                    })
                if kind == "content_block_delta":
                    delta_type = event["delta"].get("type")
                    if delta_type not in outcome["deltas"]:
                        outcome["deltas"].append(delta_type)
                if kind == "message_delta":
                    outcome["stop_reason"] = event["delta"].get("stop_reason")
                if kind == "message_start" or kind == "message_delta":
                    usage = event.get("usage", event.get("message", {}).get("usage", {}))
                    outcome["usage"].update({key: value for key, value in usage.items()
                                             if isinstance(value, int)})
                if kind == "error":
                    outcome["stream_error"] = event.get("error", {}).get("type")
    except HTTPError as error:
        outcome["http_status"] = error.code
        try:
            info = json.load(error).get("error", {})
            outcome["http_error_type"] = info.get("type", info.get("code"))
        except ValueError:
            pass
    return mode, outcome


with ThreadPoolExecutor(max_workers=2) as workers:
    results = dict(workers.map(probe, ("disabled", "enabled")))
print(json.dumps({"model": MODEL, "endpoint": ENDPOINT, "results": results}, indent=2))
