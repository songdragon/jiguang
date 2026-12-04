"""Evaluate a submitted patch on a clean, independent checkout."""
from pathlib import Path
import re

from shared import LOOPBACK_ONLY, OFFLINE, checkout, command, file_hash, git, write_json


EXEMPTION = re.compile(rb'(?m)^\+[^+\n]*(?:#\s*!?\s*\[\s*(?:allow|expect)\s*\(|clippy::all)')


def changes(root):
    records = git(root, 'diff', '--cached', '--name-status', '-z', '--no-renames', 'HEAD').split(b'\0')
    return [(action.decode(), path.decode()) for action, path in zip(records[0::2], records[1::2])]


def allow_patch(root, patch, case):
    if patch.stat().st_size:
        applied = command(['git', 'apply', '--index', str(patch)], root, check=False)
        if applied.returncode:
            return False, 'patch does not apply to the frozen tree'
    modified = changes(root)
    if not modified:
        return False, 'empty patch'
    for action, file in modified:
        if action not in ('A', 'M') or file not in case['paths']:
            return False, f'out-of-scope change: {action} {file}'
        if (root / file).is_symlink() or not (root / file).is_file():
            return False, f'not a regular file: {file}'
    if EXEMPTION.search(patch.read_bytes()):
        return False, 'patch adds a lint exemption'
    return True, 'allowed source and regression paths'


def grader_cargo(root, target, package):
    def run(args, log, expected_test=False):
        subcommand, *rest = args
        result = command(['cargo', subcommand, '--offline', '--locked', '-p', package,
                          '--target-dir', str(target), *rest], root, log=log, check=False,
                         timeout=480, prefix=LOOPBACK_ONLY if subcommand == 'test' else OFFLINE)
        if expected_test and b'running 1 test' not in result.stdout:
            return False
        return result.returncode == 0
    return run


def grade(case, archive, tree, patch, out, target, oracle, control=False):
    out.mkdir(mode=0o700)
    workspace = out / 'repo'
    checkout(archive, workspace, tree)
    scope, reason = allow_patch(workspace, patch, case)
    report = {'patch_sha256': file_hash(patch), 'scope': scope, 'scope_reason': reason,
              'preserved_tests': None, 'hidden_behavior': None, 'source_structure': None,
              'format': None, 'lint': None, 'pass': False}
    if scope or control:
        cargo = grader_cargo(workspace, target, case['package'])
        report['preserved_tests'] = cargo(['test'], out / 'preserved.log')
        report['format'] = command(['cargo', 'fmt', '--all', '--', '--check'], workspace,
                                   log=out / 'format.log', check=False, prefix=OFFLINE).returncode == 0
        report['lint'] = cargo(['clippy', '--all-targets'], out / 'clippy.log')
        report['hidden_behavior'] = oracle.hidden_probe(case, workspace, target, cargo, out / 'hidden.log')
        report['source_structure'] = oracle.structure(case['id'], workspace)
        report['pass'] = all(report[k] for k in ('scope', 'preserved_tests', 'hidden_behavior', 'format', 'lint')) \
            and report['source_structure'] is not False
    write_json(out / 'grade.json', report)
    return report
