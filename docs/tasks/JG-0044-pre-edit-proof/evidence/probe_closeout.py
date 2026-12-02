"""Opt-in replay of the two closeout requests. Archive model decisions and reported usage."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
from urllib.request import Request, urlopen


def probe(item):
    path, repeat, messages = item
    wire = path.read_bytes()
    endpoint, auth = (
        ("https://api.deepseek.com/anthropic/v1/messages",
         {"x-api-key": os.environ["DEEPSEEK_API_KEY"], "anthropic-version": "2023-06-01"})
        if messages else
        ("https://api.openai.com/v1/responses", {"authorization": "Bearer " + os.environ["OPENAI_API_KEY"]})
    )
    request = Request(
        endpoint,
        data=wire,
        headers={
            **auth,
            "content-type": "application/json",
            "accept": "text/event-stream",
        },
    )
    with urlopen(request, timeout=90) as response:
        events = (json.loads(line.removeprefix(b"data: ")) for line in response
                  if line.startswith(b"data: {"))
        final = messages_result(events) if messages else responses_result(events)
    message = final["message"]
    try:
        decision = json.loads(message)
    except json.JSONDecodeError:
        decision = {"outcome": None, "message": message}
    return dict(arm=path.stem, repeat=repeat, wire_bytes=len(wire), sha256=hashlib.sha256(wire).hexdigest(),
                model=final["model"], status=final["status"], usage=final.get("usage"), decision=decision)


def responses_result(events):
    for event in events:
        if event["type"] in {"response.completed", "response.incomplete", "response.failed"}:
            final = event["response"]
            message = "".join(part["text"] for output in final.get("output", [])
                              if output["type"] == "message" for part in output["content"]
                              if part["type"] == "output_text")
            return dict(model=final["model"], status=final["status"], usage=final.get("usage"),
                        message=message)
    raise RuntimeError("The stream returned no terminal event.")


def messages_result(events):
    text, usage = [], {}
    model = stop = None
    for event in events:
        kind = event["type"]
        if kind == "message_start":
            model = event["message"]["model"]
            usage.update(event["message"].get("usage", {}))
        elif kind == "content_block_start" and event["content_block"]["type"] == "text":
            text.append(event["content_block"].get("text", ""))
        elif kind == "content_block_delta" and event["delta"]["type"] == "text_delta":
            text.append(event["delta"]["text"])
        elif kind == "message_delta":
            stop = event["delta"].get("stop_reason", stop)
            usage.update(event.get("usage", {}))
        elif kind == "message_stop":
            return dict(model=model, status=stop, usage=usage, message="".join(text))
    raise RuntimeError("The stream returned no terminal event.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--messages", action="store_true")
    args = parser.parse_args()
    cases = [(args.directory / f"{arm}.json", repeat, args.messages) for repeat in range(1, 4)
             for arm in (("baseline", "retained") if repeat % 2 else ("retained", "baseline"))]
    with ThreadPoolExecutor(max_workers=2) as pool:
        receipts = list(pool.map(probe, cases))
    print(json.dumps(receipts, ensure_ascii=False, indent=2))
