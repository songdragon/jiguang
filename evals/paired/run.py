"""Run both paired arms with a local Fake provider and grade independent patches."""
import argparse
import importlib.util
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
from judge import grade
from shared import (CONFIG, FROZEN, HERE, OFFLINE_PROFILE, checkout, command, digest, file_hash, git,
                    patch, prompt, read_json, runtime, source_archives, target_checks, write_json)


ARMS = ('minimal', 'jiguang')


def verified_suite(private):
    frozen = read_json(FROZEN)
    config = read_json(CONFIG)
    actual_runtime = runtime(HERE)
    if file_hash(CONFIG) != frozen['cases_spec_sha256'] or actual_runtime != frozen['runtime']:
        raise RuntimeError('Paired configuration or host runtime differs from the freeze.')
    if file_hash(private / 'judge_cases.py') != frozen['private_judge_sha256']:
        raise RuntimeError('Independent grader differs from the freeze.')
    if any(file_hash(HERE / name) != expected for name, expected in frozen['runner_files'].items()):
        raise RuntimeError('Runner or grader code differs from the freeze.')
    receipts = {entry['case_id']: entry for entry in frozen['cases']}
    for case in config['cases']:
        key = case['id']
        receipt = receipts[key]
        expected = {'prompt_sha256': digest(prompt(case).encode()),
                    'fake_sha256': file_hash(private / key / 'fake.json'),
                    'reference_sha256': file_hash(private / key / 'reference.patch')}
        if any(receipt[k] != v for k, v in expected.items()):
            raise RuntimeError(f'Input differs from the freeze: {key}')
    loader = importlib.util.spec_from_file_location('private_oracle', private / 'judge_cases.py')
    oracle = importlib.util.module_from_spec(loader)
    loader.loader.exec_module(oracle)
    return config, receipts, oracle


def arm_order(seed, case_id):
    return ARMS if int(digest(f'{seed}:{case_id}'.encode()), 16) % 2 else ARMS[::-1]


def deny_private(private):
    if sys.platform != 'darwin':
        raise RuntimeError('This local runner uses the frozen macOS offline sandbox.')
    profile = f'{OFFLINE_PROFILE} (deny file-read* (subpath {json.dumps(str(private))}))'
    return ['/usr/bin/sandbox-exec', '-p', profile]


def run_arm(case, arm, config, receipt, args, archive, out, target, private):
    out.mkdir(mode=0o700)
    root = out / 'repo'
    checkout(archive, root, config['sources'][case['source']]['tree'])
    if receipt['cargo_lock_sha256'] != file_hash(root / 'Cargo.lock'):
        raise RuntimeError(f"{case['id']} lockfile differs from the freeze.")
    source_head = git(root, 'rev-parse', 'HEAD').decode().strip()
    script = out / 'fake.json'
    script.write_bytes((private / case['id'] / 'fake.json').read_bytes())
    base = [str(args.binary), '--workspace', str(root), '--data-dir', str(out / 'state')]
    budget = [value for key, setting in config['budget'].items()
              for value in ('--' + key.replace('_', '-'), str(setting))]
    accept = target_checks(case, target)
    arm_flags = ['--minimal-loop'] if arm == 'minimal' else ['--review-before-completion']
    run = [*base, 'run', prompt(case), '--fake-script', str(script), '--accept', json.dumps(accept),
           *budget, *arm_flags]
    prefix = deny_private(private)
    write_json(out / 'invocation.json', {'arm': arm, 'source_head': source_head, 'argv': run})
    result = command(run, root, log=out / 'run.log', check=False, timeout=config['budget']['timeout'] + 30,
                     prefix=prefix)
    event_read = command([*base, 'status', '--events'], root, prefix=prefix)
    events_file = out / 'events.jsonl'
    events_file.write_bytes(event_read.stdout)
    events = [json.loads(line) for line in event_read.stdout.splitlines()]
    ledger_end = next(e['report'] for e in reversed(events) if e['kind'] == 'run_settled')
    if any(e['kind'] == 'run_started' and e['run']['model']['provider'] != 'fake' for e in events):
        raise RuntimeError('Offline runner observed an unexpected provider.')
    diff = out / 'candidate.patch'
    diff.write_bytes(patch(root))
    return diff, {'cli_exit': result.returncode, 'outcome': ledger_end['outcome'],
                  'steps': ledger_end['steps'], 'tools': ledger_end['tools'],
                  'known_tokens': ledger_end['known_tokens'], 'source_head': source_head,
                  'events_sha256': file_hash(events_file), 'patch_sha256': file_hash(diff)}


def evaluate(case, config, receipt, args, archives, oracle):
    out = args.out / case['id']
    out.mkdir(mode=0o700)
    archive = archives[case['source']]
    expected_tree = config['sources'][case['source']]['tree']
    target = args.cache / 'judge' / case['source']
    blank = out / 'initial.patch'
    blank.touch()
    base = grade(case, archive, expected_tree, blank, out / 'initial-grade', target, oracle, control=True)
    runs = {}
    order = arm_order(config['order_seed'], case['id'])
    for arm in order:
        arm_out = out / arm
        candidate, report = run_arm(case, arm, config, receipt, args, archive, arm_out,
                                    args.cache / 'public' / case['source'], args.private)
        report['independent'] = grade(case, archive, expected_tree, candidate, arm_out / 'grade', target, oracle)
        report['reference_matches'] = report['patch_sha256'] == receipt['reference_sha256']
        runs[arm] = report
    calibrated = calibrates(case['kind'], base)
    same_head = len({result['source_head'] for result in runs.values()}) == 1
    return {'id': case['id'], 'kind': case['kind'], 'order': order, 'base': base,
            'control_calibrated': calibrated, 'same_head': same_head, 'runs': runs}


def calibrates(kind, base):
    if base['pass'] or not all(base[key] for key in ('preserved_tests', 'format', 'lint')):
        return False
    if kind == 'refactor':
        return base['hidden_behavior'] and base['source_structure'] is False
    return base['hidden_behavior'] is False


def passed(case):
    return case['control_calibrated'] and case['same_head'] and all(
        run['independent']['pass'] and run['outcome'] == 'completed' and run['reference_matches']
        for run in case['runs'].values()
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('binary', 'jiguang-repo', 'baize-repo', 'private', 'cache', 'out'):
        parser.add_argument('--' + flag, type=lambda p: Path(p).resolve(), required=True)
    parser.add_argument('--case', action='append')
    args = parser.parse_args()
    if args.out.is_relative_to(HERE) or args.private.is_relative_to(args.out):
        parser.error('--out must be outside the evaluation source and private inputs')
    config, receipts, oracle = verified_suite(args.private)
    selected = [case for case in config['cases'] if not args.case or case['id'] in args.case]
    if not selected or args.case and set(args.case) != {case['id'] for case in selected}:
        parser.error('Select only frozen cases.')
    args.out.mkdir(mode=0o700)
    archives = source_archives(config, {'jiguang': args.jiguang_repo, 'baize': args.baize_repo}, args.out)
    summary = {'mode': 'offline_fixture', 'provider_requests': 0, 'billed_tokens': 0,
               'binary_sha256': file_hash(args.binary), 'suite_manifest_sha256': file_hash(FROZEN), 'cases': []}
    for case in selected:
        report = evaluate(case, config, receipts[case['id']], args, archives, oracle)
        summary['cases'].append(report)
        write_json(args.out / 'summary.json', summary)
        print(case['id'], ' '.join(f"{arm}={run['outcome']}/{run['independent']['pass']}"
                                   for arm, run in report['runs'].items()), flush=True)
    return 0 if all(map(passed, summary['cases'])) else 1


if __name__ == '__main__':
    sys.exit(main())
