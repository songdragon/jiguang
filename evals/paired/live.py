"""Execute approved one-run pairs on the frozen suite and record exact provider receipts."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
import json
import os
from pathlib import Path
import select
import shutil
import socket
import socketserver
import subprocess
import sys
from threading import Thread
import time
from urllib.parse import urlsplit

sys.dont_write_bytecode = True
from judge import grade
from run import arm_order, verified_suite
from shared import (FROZEN, HERE, OFFLINE_PROFILE, checkout, command, environment, file_hash,
                    git, patch, read_json, source_archives, target_checks, write_json, prompt)


@dataclass(frozen=True)
class Binding:
    provider: str
    protocol: str
    model: str
    endpoint: str
    key: str

    def flags(self):
        result = ['--provider', self.provider, '--protocol', self.protocol, '--model', self.model,
                  '--endpoint', self.endpoint, '--api-key-env', self.key]
        return result + (['--thinking', 'disabled'] if self.protocol == 'messages' else [])


BINDINGS = (
    Binding('openai', 'responses', 'gpt-6.2-sol', 'https://api.openai.com/v1/responses', 'OPENAI_API_KEY'),
    Binding('deepseek', 'messages', 'deepseek-flash', 'https://api.deepseek.com/anthropic/v1/messages', 'DEEPSEEK_API_KEY'),
    Binding('anthropic', 'messages', 'glm-5.4', 'https://open.bigmodel.cn/api/anthropic/v1/messages', 'GLM_API_KEY'),
)


class ConnectHandler(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(15)
        try:
            method, destination, _ = self.rfile.readline(8192).decode('ascii').strip().split()
            if method != 'CONNECT' or destination.lower() != f'{self.server.host}:443':
                self.reply(b'403 Forbidden')
                return
            if not self.consume_headers():
                return
            with socket.create_connection((self.server.host, 443), timeout=15) as upstream:
                self.reply(b'200 Connection Established')
                upstream.settimeout(120)
                self.request.settimeout(120)
                relay(self.request, upstream)
        except (OSError, ValueError):
            return

    def reply(self, status):
        self.wfile.write(b'HTTP/1.1 ' + status + b'\r\n\r\n')

    def consume_headers(self):
        for _ in range(64):
            line = self.rfile.readline(8192)
            if line == b'\r\n':
                return True
            if not line or not line.endswith(b'\r\n'):
                break
        self.reply(b'400 Bad Request')
        return False


def relay(client, upstream):
    peers = {client: upstream, upstream: client}
    while True:
        readable, _, _ = select.select(list(peers), [], [], 140)
        if not readable:
            return
        for origin in readable:
            data = origin.recv(65_536)
            if not data:
                return
            peers[origin].sendall(data)


class ProviderProxy(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self, host):
        self.host = host
        super().__init__(('127.0.0.1', 0), ConnectHandler)

    def __enter__(self):
        Thread(target=self.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *exc):
        self.shutdown()
        self.server_close()

    @property
    def local(self):
        return f'127.0.0.1:{self.server_address[1]}'


def sandbox(real_home, toolchain, live_out, arm, outbound=None):
    rules = [OFFLINE_PROFILE,
             f'(deny file-read-data file-write* (subpath {json.dumps(str(real_home))}))',
             f'(allow file-read-data (subpath {json.dumps(str(toolchain))}))',
             f'(deny file-read-data file-write* (subpath {json.dumps(str(live_out))}))',
             f'(allow file-read-data file-write* (subpath {json.dumps(str(arm))}))']
    if outbound:
        _, port = outbound.rsplit(':', 1)
        rules.append(f'(allow network-outbound (remote ip "localhost:{port}"))')
    return ('/usr/bin/sandbox-exec', '-p', ' '.join(rules))


def prepare_home(args, binding, caches):
    home = args.cache / 'homes' / binding.model
    cargo = home / '.cargo'
    cargo.mkdir(mode=0o700, parents=True, exist_ok=True)
    tmp = home / 'temp'
    tmp.mkdir(mode=0o700, exist_ok=True)
    ensure_clone(caches, cargo / 'registry')
    return home, tmp


def ensure_clone(source, destination):
    if destination.exists():
        return
    destination.parent.mkdir(parents=True, exist_ok=True)
    # APFS shares unchanged blocks while concurrent runs keep separate build locks.
    staging = destination.with_name(destination.name + '.staging')
    try:
        subprocess.run(['/bin/cp', '-c', '-p', '-R', source, staging], check=True,
                       capture_output=True, timeout=300)
    except (OSError, subprocess.SubprocessError):
        if staging.exists():
            shutil.rmtree(staging)
        shutil.copytree(source, staging, symlinks=True)
    staging.rename(destination)


def agent_env(args, binding, home, tmp, proxy):
    env = environment()
    for name in ('RUSTUP_HOME', 'CARGO_HOME'):
        env.pop(name, None)
    env.update(HOME=str(home), TMPDIR=str(tmp), PATH=f'{args.toolchain}/bin:/usr/bin:/bin:/usr/sbin:/sbin',
               HTTPS_PROXY=f'http://{proxy.local}', NO_PROXY='')
    env[binding.key] = os.environ[binding.key]
    return env


def planned(case, arm, config, args, root, state, target, binding):
    base = [str(args.binary), '--workspace', str(root), '--data-dir', str(state)]
    budget = [value for key, setting in config['budget'].items()
              for value in ('--' + key.replace('_', '-'), str(setting))]
    arm_flags = ['--minimal-loop'] if arm == 'minimal' else ['--review-before-completion']
    run = [*base, 'run', prompt(case), '--accept', json.dumps(target_checks(case, target)), *budget,
           '--max-runs', '1', *arm_flags, *binding.flags()]
    return run, [*base, 'status', '--events']


def run_once(argv, root, log, process_env, prefix, timeout):
    start = time.monotonic()
    with log.open('wb') as stream:
        child = subprocess.Popen([*prefix, *argv], cwd=root, env=process_env, stdout=stream,
                                 stderr=subprocess.STDOUT)
        try:
            code = child.wait(timeout)
        except subprocess.TimeoutExpired:
            child.terminate()
            try:
                code = child.wait(12)
            except subprocess.TimeoutExpired:
                child.kill()
                code = child.wait()
    return code, int((time.monotonic() - start) * 1000)


def read_events(status, out, root, env, prefix):
    read = subprocess.run([*prefix, *status], cwd=root, env=env, timeout=45, capture_output=True)
    events = out / 'events.jsonl'
    events.write_bytes(read.stdout)
    if read.returncode:
        (out / 'status-error.log').write_bytes(read.stderr)
    return [json.loads(line) for line in events.read_bytes().splitlines()], file_hash(events)


def receipt(events):
    starts = [event for event in events if event['kind'] == 'model_started']
    finishes = [event for event in events if event['kind'] == 'model_finished']
    responses = [event['usage'] for event in finishes if event.get('usage') is not None]
    return {'requests_started': len(starts), 'responses_with_usage': len(responses),
            'requests_without_receipt': len(starts) - len(responses),
            'input_tokens': sum(row['input_tokens'] for row in responses),
            'output_tokens': sum(row['output_tokens'] for row in responses),
            'model_errors': [event['error'] for event in finishes if event.get('error')]}


def finish_report(events, cli_exit, elapsed, events_hash):
    report = next((event['report'] for event in reversed(events) if event['kind'] == 'run_settled'), None)
    return {'cli_exit': cli_exit, 'duration_ms': elapsed, 'events_sha256': events_hash, 'report': report,
            'usage': receipt(events), 'runs_started': sum(event['kind'] == 'run_started' for event in events)}


def session(case, arm, binding, config, frozen, args, archive, out, target, env, local):
    out.mkdir(mode=0o700)
    root = out / 'repo'
    checkout(archive, root, config['sources'][case['source']]['tree'])
    if file_hash(root / 'Cargo.lock') != frozen['cargo_lock_sha256']:
        raise RuntimeError(f"{case['id']}: checkout lockfile differs from the freeze")
    head = git(root, 'rev-parse', 'HEAD').decode().strip()
    argv, status = planned(case, arm, config, args, root, out / 'state', target, binding)
    prefix = sandbox(args.real_home, args.toolchain, args.out, out, local)
    write_json(out / 'invocation.json', {'arm': arm, 'source_head': head, 'argv': argv, 'case': case['id']})
    code, elapsed = run_once(argv, root, out / 'run.log', env, prefix, config['budget']['timeout'] + 30)
    no_key = {name: value for name, value in env.items() if name != binding.key}
    events, events_hash = read_events(status, out, root, no_key,
                                     sandbox(args.real_home, args.toolchain, args.out, out))
    result = finish_report(events, code, elapsed, events_hash)
    result['source_head'] = head
    result['arm'] = arm
    if result['runs_started'] > 1:
        raise RuntimeError('More than one run started for this arm.')
    diff = out / 'candidate.patch'
    diff.write_bytes(patch(root))
    result['patch_sha256'] = file_hash(diff)
    write_json(out / 'result.json', result)
    return diff, result


def score(case, config, archive, patch_file, out, target, oracle):
    try:
        return grade(case, archive, config['sources'][case['source']]['tree'], patch_file, out, target, oracle)
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        return {'pass': None, 'infrastructure_error': str(error)}


def run_model(binding, config, receipts, args, archives, oracle, graders, cached_registry):
    model_dir = args.out / binding.model
    model_dir.mkdir(mode=0o700)
    home, tmp = prepare_home(args, binding, cached_registry)
    jobs = []
    with ProviderProxy(urlsplit(binding.endpoint).hostname) as proxy:
        env = agent_env(args, binding, home, tmp, proxy)
        for case in config['cases']:
            case_dir = model_dir / case['id']
            case_dir.mkdir(mode=0o700)
            archive = archives[case['source']]
            for arm in arm_order(config['order_seed'], case['id']):
                out = case_dir / arm
                print(f'START {binding.model} {case["id"]} {arm}', flush=True)
                try:
                    candidate, result = session(case, arm, binding, config, receipts[case['id']], args,
                                                archive, out, args.cache / 'public' / binding.model / case['source'], env, proxy.local)
                except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
                    write_json(case_dir / f'{arm}-infrastructure.json', {'error': str(error)})
                    print(f'ERROR {binding.model} {case["id"]} {arm}: {type(error).__name__}', flush=True)
                    continue
                report = result['report'] or {}
                use = result['usage']
                print(f'END {binding.model} {case["id"]} {arm} {report.get("outcome", "unsettled")} '
                      f'{use["input_tokens"]}+{use["output_tokens"]} tokens / {use["requests_without_receipt"]} unknown', flush=True)
                future = graders.submit(score, case, config, archive, candidate, out / 'grade',
                                        args.cache / 'judge' / case['source'], oracle)
                jobs.append((out, result, future))
    for out, result, future in jobs:
        result['independent'] = future.result()
        write_json(out / 'result.json', result)
        print(f'GRADE {binding.model} {out.parent.name} {out.name} {result["independent"]["pass"]}', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('binary', 'jiguang-repo', 'baize-repo', 'private', 'cache', 'out'):
        parser.add_argument('--' + flag, type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument('--confirm-paid', action='store_true')
    args = parser.parse_args()
    if not args.confirm_paid or sys.platform != 'darwin':
        parser.error('Paid execution requires --confirm-paid and the frozen Darwin runtime.')
    if args.out.is_relative_to(HERE) or args.private.is_relative_to(args.out):
        parser.error('--out must be outside the evaluation source and private inputs')
    absent = [binding.key for binding in BINDINGS if not os.environ.get(binding.key)]
    if absent:
        parser.error(f'Missing configured credentials: {", ".join(absent)}')
    config, receipts, oracle = verified_suite(args.private)
    prior = read_json(args.private / 'evidence/offline-v1/summary.json')
    if file_hash(args.binary) != prior['binary_sha256'] or file_hash(FROZEN) != prior['suite_manifest_sha256']:
        parser.error('The comparison binary or freeze differs from the verified offline receipt.')
    args.real_home = Path.home().resolve()
    args.toolchain = Path(command(['rustc', '--print', 'sysroot'], HERE).stdout.decode().strip()).resolve()
    cached_registry = Path(os.environ.get('CARGO_HOME', args.real_home / '.cargo')).resolve() / 'registry'
    args.out.mkdir(mode=0o700)
    archives = source_archives(config, {'jiguang': args.jiguang_repo, 'baize': args.baize_repo}, args.out)
    for binding in BINDINGS:
        prepare_home(args, binding, cached_registry)
    expected = {case['id']: arm_order(config['order_seed'], case['id']) for case in config['cases']}
    write_json(args.out / 'manifest.json', {'bindings': [vars(binding) for binding in BINDINGS], 'budget': config['budget'],
              'binary_sha256': file_hash(args.binary), 'suite_manifest_sha256': file_hash(FROZEN), 'case_order': expected,
              'runner_sha256': file_hash(Path(__file__)), 'trial_per_arm': 1,
              'planned_runs': len(BINDINGS) * len(expected) * 2})
    # Serial grading keeps Cargo cache access independent of provider-run deadlines.
    with ThreadPoolExecutor(max_workers=1) as graders, ThreadPoolExecutor(max_workers=len(BINDINGS)) as models:
        active = [models.submit(run_model, binding, config, receipts, args, archives, oracle, graders, cached_registry)
                  for binding in BINDINGS]
        for worker in as_completed(active):
            worker.result()


if __name__ == '__main__':
    main()
