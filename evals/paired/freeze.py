"""Freeze sources, public inputs, and separately stored referee assets."""
import argparse
import difflib
import importlib.util
import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
from shared import (CONFIG, FROZEN, HERE, checkout, command, digest, file_hash, git,
                    patch, prompt, read_json, runtime, source_archives, write_json)


def script_tool(name, **arguments):
    return {'action': 'tool', 'call': {'tool': name, **arguments}}


def changed_fragments(old, new, path):
    original = old.decode().splitlines(keepends=True)
    updated = new.decode().splitlines(keepends=True)
    changes = difflib.SequenceMatcher(None, original, updated, autojunk=False)
    for size in (3, 6, 12, 24):
        edits = []
        for group in changes.get_grouped_opcodes(size):
            before = ''.join(original[group[0][1]:group[-1][2]])
            after = ''.join(updated[group[0][3]:group[-1][4]])
            if not before or old.decode().count(before) != 1:
                break
            edits.append({'path': path, 'expected_sha256': digest(old), 'old': before, 'new': after})
        else:
            return edits
    raise RuntimeError(f'No unique fragment anchors for {path}')


def fake_turns(root, paths):
    turns = []
    edits = []
    for path in paths:
        new = (root / path).read_bytes()
        old = command(['git', 'show', f'HEAD:{path}'], root, check=False)
        if old.returncode:
            turns.append(script_tool('write_file', path=path, contents=new.decode(), expected_sha256=None))
            continue
        turns.append(script_tool('read_file', path=path, start_line=1, end_line=5))
        edits.extend(changed_fragments(old.stdout, new, path))
    if edits:
        turns.append(script_tool('apply_patch', edits=edits))
    turns.append(script_tool('verify', criterion_id='compile'))
    verdict = json.dumps({'outcome': 'finish', 'message': 'Scripted delivery for evaluator wiring.'})
    return [*turns, *([{'action': 'finish', 'message': verdict}] * 6)]


def freeze_case(case, archive, source, root, private, reference):
    workspace = root / case['id']
    checkout(archive, workspace, source['tree'])
    lock_hash = file_hash(workspace / 'Cargo.lock')
    reference(workspace)
    changes = git(workspace, 'status', '--porcelain', '-z', '--untracked-files=all').split(b'\0')
    paths = [change[3:].decode() for change in changes if change]
    if not paths or not set(paths).issubset(case['paths']):
        raise ValueError(f"Reference changed unexpected paths: {case['id']}: {paths}")
    edition = '2024' if case['source'] == 'jiguang' else '2021'
    command(['rustfmt', '--edition', edition, '--config', 'skip_children=true', *paths], workspace)
    result = private / case['id']
    result.mkdir(mode=0o700, exist_ok=True)
    write_json(result / 'fake.json', fake_turns(workspace, paths))
    (result / 'reference.patch').write_bytes(patch(workspace))
    return {'case_id': case['id'], 'cargo_lock_sha256': lock_hash,
            'prompt_sha256': digest(prompt(case).encode()),
            'fake_sha256': file_hash(result / 'fake.json'),
            'reference_sha256': file_hash(result / 'reference.patch')}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--jiguang-repo', type=Path, required=True)
    parser.add_argument('--baize-repo', type=Path, required=True)
    parser.add_argument('--private', type=Path, required=True)
    parser.add_argument('--out', type=Path, default=FROZEN)
    args = parser.parse_args()
    config = read_json(CONFIG)
    private = args.private.resolve(strict=True)
    module = importlib.util.spec_from_file_location('referee_refs', private / 'build_references.py')
    builder = importlib.util.module_from_spec(module)
    module.loader.exec_module(builder)
    with tempfile.TemporaryDirectory(prefix='paired-freeze-') as temporary:
        out = Path(temporary)
        roots = {name: getattr(args, f'{name}_repo').resolve() for name in config['sources']}
        archives = source_archives(config, roots, out)
        frozen = [freeze_case(case, archives[case['source']], config['sources'][case['source']],
                              out, private, builder.REFERENCE[case['id']]) for case in config['cases']]
    result = {'suite': config['suite'], 'cases_spec_sha256': file_hash(CONFIG),
              'runner_files': {name: file_hash(HERE / name) for name in ('judge.py', 'run.py', 'shared.py')},
              'private_judge_sha256': file_hash(private / 'judge_cases.py'),
              'runtime': runtime(HERE), 'cases': frozen}
    write_json(args.out, result)


if __name__ == '__main__':
    main()
