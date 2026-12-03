#!/usr/bin/env python3
"""Rebuild cold-run provider bodies locally without contacting the API."""
import argparse
import json
import os
from pathlib import Path
import subprocess

from analyze import analyze


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('runner', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('cases', type=Path, nargs='+')
    parser.add_argument('--candidate', action='store_true')
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True, mode=0o700)
    env = os.environ.copy()
    env.pop('JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH', None)
    if args.candidate:
        env['JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH'] = '1'
    results = {}
    for case in args.cases:
        name = f'{case.parent.parent.name}/{case.name}'
        wire = args.out / name
        wire.mkdir(parents=True, exist_ok=True, mode=0o700)
        replay = next(case.glob('state/*/*/private-model-replay'), wire / 'unused')
        completed = subprocess.run([args.runner, case / 'events.jsonl', replay, wire,
                                    case / 'workspace' / 'AGENTS.md'], env=env,
                                   capture_output=True, text=True)
        if completed.returncode:
            results[name] = {'error': completed.stderr.strip()}
        else:
            results[name] = analyze(case, wire)
    print(json.dumps(results, indent=2))
    return int(any(isinstance(rows, dict) for rows in results.values()))


if __name__ == '__main__':
    raise SystemExit(main())
