import json
import os
from pathlib import Path
import subprocess
import sys

root, reference, candidate = map(Path, sys.argv[1:])
root.mkdir()
env = dict(os.environ, GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull)
receipts = []
for build, runner in [('afc1871', reference), ('candidate', candidate)]:
    for index, alias in enumerate(['', '.']):
        case = root / f'{build}-{index}'
        workspace = case / 'work'
        workspace.mkdir(parents=True)
        (workspace / 'note.txt').write_text('Git discovery fixture\n')

        def run(*args):
            return subprocess.run(args, cwd=workspace, env=env, capture_output=True, text=True, timeout=30)

        assert run('git', 'init', '-q', '--template=').returncode == 0
        script = case / 'turns.json'
        script.write_text(json.dumps([
            {'action': 'tool_batch', 'calls': [
                {'call': {'tool': 'list_files', 'path': alias}},
                {'call': {'tool': 'verify', 'criterion_id': 'check-1'}},
            ]},
            {'action': 'finish', 'message': 'Checked the Git root.'},
            {'action': 'finish', 'message': 'Checked the Git root.'},
        ]))
        base = [str(runner), '--workspace', str(workspace), '--data-dir', str(case / 'state')]
        verify = json.dumps([sys.executable, '-c', 'from pathlib import Path; assert Path("note.txt").is_file()'])
        result = run(*base, 'run', 'List the Git root; then run the registered check.',
                     '--fake-script', str(script), '--verify', verify)
        (case / 'run.log').write_text(result.stdout + result.stderr)
        events = run(*base, 'status', '--events')
        assert events.returncode == 0, events
        events = [json.loads(line) for line in events.stdout.splitlines()]
        statuses = [event['result']['status'] for event in events if event['kind'] == 'tool_finished']
        skips = [event['reason'] for event in events if event['kind'] == 'tool_batch_skipped']
        status = json.loads(run(*base, 'status', '--json').stdout)
        assert status['report'] is not None, result.stdout + result.stderr
        checks = [entry['criterion_id'] for entry in status['report']['verified_checks']]
        if build == 'afc1871':
            assert statuses == ['error'] and skips == ['tool_failed'] and not checks, events
        else:
            assert statuses == ['ok', 'ok'] and not skips and checks == ['check-1'], events
        receipts.append({'build': build, 'path': alias, 'tool_results': statuses,
                         'skipped': skips, 'verified': checks, 'outcome': status['outcome']})
print(json.dumps(receipts, indent=2))
