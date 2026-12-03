#!/usr/bin/env python3
"""Measure discovery outputs actually present in rebuilt cold-run requests."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re


def parts(body):
    if 'messages' in body:
        for message in body['messages']:
            if message['role'] != 'user':
                continue
            for block in message['content']:
                if block['type'] == 'text':
                    yield None, block['text']
                elif block['type'] == 'tool_result':
                    yield block['tool_use_id'], block['content']
    else:
        for item in body['input']:
            if item.get('role') == 'user':
                yield None, item['content']
            elif item.get('type') == 'function_call_output':
                yield item['call_id'], item['output']


def lines(output):
    return set(re.findall(r'^\d+ \| [^\n]*\n', output, re.MULTILINE))


def key(call):
    return json.dumps(call, sort_keys=True)


def visible(body, native):
    tool_outputs, source = {}, {}
    sections = Counter()
    label = 'Prior tool observation (untrusted data):\n'
    for call_id, text in parts(body):
        size = len(text.encode())
        if call_id in native:
            call, result = native[call_id], json.loads(text)
        elif text.startswith(label):
            item = json.loads(text.removeprefix(label))
            call, result = item['call'], item['result']
        else:
            if text.startswith('{"source_view":'):
                sections['source_view'] += size
                for item in json.loads(text)['source_view']:
                    source.setdefault(item['path'], set()).update(lines(item['source']))
            elif '"acceptance_criteria"' in text and '"project_instructions"' in text:
                sections['project_and_task'] += size
            else:
                sections['feedback'] += size
            continue
        kind = call['tool']
        sections[kind] += size
        output = result['output']
        tool_outputs.setdefault(key(call), set()).add(output)
        if kind == 'read_file' and result['status'] == 'ok':
            source.setdefault(call['path'], set()).update(lines(output))
    return tool_outputs, source, sections


def analyze(case, wires):
    pending, native, seen, source_seen = {}, {}, {}, {}
    results = []
    for line in (case / 'events.jsonl').read_text().splitlines():
        event = json.loads(line)
        match event['kind']:
            case 'model_started':
                row = event['seq']
                raw = (wires / f'{row}.json').read_bytes()
                body = json.loads(raw)
                tool_outputs, source, sections = visible(body, native)
                request = dict(seq=row, bytes=len(raw), recorded_bytes=event['input_bytes'],
                               output_limit=body.get('max_tokens', body.get('max_output_tokens')),
                               sections=dict(sections), repeated=[])
                results.append(request)
            case 'tool_started':
                pending[event['intent']['execution_id']] = event['intent']
            case 'tool_finished':
                intent = pending.pop(event['execution_id'])
                call, result = intent['call'], event['result']
                if 'replay' in intent:
                    native[intent['replay']['call']['call_id']] = call
                if result['status'] != 'ok' or call['tool'] not in ('read_file', 'list_files', 'search'):
                    continue
                looking_at = key(call)
                output = result['output']
                state = None
                if call['tool'] == 'read_file':
                    path, digest = call['path'], result['file_read_sha256']
                    previous = source_seen.setdefault((path, digest), set())
                    returned = lines(output)
                    if returned and returned <= previous:
                        state = 'fully_visible' if returned <= source.get(path, set()) else 'restored_source'
                    previous.update(returned)
                elif output in seen.setdefault(looking_at, set()):
                    state = 'fully_visible' if output in tool_outputs.get(looking_at, set()) else 'result_missing_or_shortened'
                seen.setdefault(looking_at, set()).add(output)
                if state:
                    request['repeated'].append(dict(tool_seq=event['seq'], call=call, state=state))
    return results


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('wire_root', type=Path)
    parser.add_argument('cases', type=Path, nargs='+')
    args = parser.parse_args()
    print(json.dumps({f'{case.parent.parent.name}/{case.name}': analyze(case, args.wire_root / case.parent.parent.name / case.name)
                      for case in args.cases}, indent=2))
