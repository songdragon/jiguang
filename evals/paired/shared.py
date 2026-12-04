"""Reproducible inputs and Git operations for the paired evaluation."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
CONFIG = HERE / 'cases.json'
FROZEN = HERE / 'frozen.json'
OFFLINE_PROFILE = '(version 1) (allow default) (deny network*)'
OFFLINE = ('/usr/bin/sandbox-exec', '-p', OFFLINE_PROFILE)
LOOPBACK_ONLY = ('/usr/bin/sandbox-exec', '-p', OFFLINE_PROFILE
                 + ' (allow network-inbound (local ip "localhost:*"))'
                 + ' (allow network-outbound (remote ip "localhost:*"))')


def digest(data):
    return hashlib.sha256(data).hexdigest()


def file_hash(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def read_json(path):
    return json.loads(path.read_bytes())


def write_json(path, result):
    path.write_text(json.dumps(result, ensure_ascii=False, indent=2, sort_keys=True) + '\n')


def environment():
    preserved = ('PATH', 'HOME', 'TMPDIR', 'LANG', 'LC_ALL', 'RUSTUP_HOME', 'CARGO_HOME')
    return {**{name: os.environ[name] for name in preserved if name in os.environ},
            'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': os.devnull, 'TZ': 'UTC',
            'CARGO_NET_OFFLINE': 'true', 'PYTHONDONTWRITEBYTECODE': '1'}


def command(args, cwd, *, log=None, check=True, timeout=60, prefix=()):
    result = subprocess.run([*prefix, *args], cwd=cwd, env=environment(), timeout=timeout,
                            capture_output=True)
    if log is not None:
        log.write_bytes(result.stdout + result.stderr)
    if check and result.returncode:
        raise RuntimeError(f'{args[:3]} exited {result.returncode}\n'
                           + result.stderr.decode(errors='replace')[-1200:])
    return result


def git(root, *args):
    return command(['git', *args], root).stdout


def tree(root):
    return git(root, 'rev-parse', 'HEAD^{tree}').decode().strip()


def source_archives(config, roots, out):
    archives = {}
    for name, definition in config['sources'].items():
        root = roots[name]
        revision = definition['commit']
        actual = git(root, 'rev-parse', f'{revision}^{{tree}}').decode().strip()
        if actual != definition['tree']:
            raise RuntimeError(f'{name} source tree did not match the freeze.')
        path = out / f'{name}.tar'
        command(['git', 'archive', '--format=tar', '--output', str(path), revision], root)
        archives[name] = path
    return archives


def checkout(archive, root, expected):
    root.mkdir(mode=0o700)
    with tarfile.open(archive) as tar:
        tar.extractall(root, filter='data')
    git(root, 'init', '-q', '-b', 'main')
    git(root, 'config', 'maintenance.auto', 'false')
    git(root, 'config', 'gc.auto', '0')
    git(root, 'add', '-f', '--all')
    command(['env', 'GIT_AUTHOR_DATE=2000-01-01T00:00:00Z', 'GIT_COMMITTER_DATE=2000-01-01T00:00:00Z',
             'git', '-c', 'user.name=Paired Eval', '-c', 'user.email=eval@example.invalid',
             '-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null',
             'commit', '-qm', 'Frozen source tree'], root)
    if tree(root) != expected:
        raise RuntimeError(f'Archive differs from frozen source tree: {root.name}')


def prompt(case):
    return (HERE / 'tasks' / f'{case["id"]}.md').read_text()


def target_checks(case, target):
    package = case['package']
    return {'id': 'compile', 'requirement': f'{package} builds from the locked workspace.',
            'argv': ['cargo', 'check', '--locked', '--offline', '-p', package, '--target-dir', str(target)]}


def runtime(root):
    return {name: command(args, root).stdout.decode().strip() for name, args in {
        'rustc': ['rustc', '-Vv'], 'cargo': ['cargo', '-V'], 'rustfmt': ['rustfmt', '-V'],
        'clippy': ['cargo', 'clippy', '-V'],
        'git': ['git', '--version'], 'python': [sys.executable, '--version'],
        'os': ['uname', '-srm'],
    }.items()}


def patch(root):
    # Include new files but leave index and working tree under the evaluator's control.
    git(root, 'add', '--all')
    return git(root, 'diff', '--cached', '--no-ext-diff', '--binary', 'HEAD')
