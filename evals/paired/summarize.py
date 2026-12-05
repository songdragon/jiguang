"""Render the completed paid comparison without copying private oracle output."""
import argparse
from collections import Counter
from pathlib import Path
import re

from shared import read_json, write_json


CHECKS = {
    'preserved_tests': '项目测试', 'hidden_behavior': '隐藏行为',
    'source_structure': '重构结构', 'format': '格式', 'lint': 'Clippy',
}
REDACT = re.compile(r'(?i)(?:sk-(?:proj-|ant-)?[a-z0-9_-]{20,}|bearer\s+[a-z0-9_.-]{20,})')


def compact(text):
    return REDACT.sub('[redacted]', ' '.join(str(text).split())).replace('|', r'\|')[:240]


def collect(root):
    manifest = read_json(root / 'manifest.json')
    models = [binding['model'] for binding in manifest['bindings']]
    rows = []
    for model in models:
        for case, order in manifest['case_order'].items():
            rows.extend(row(root / model / case, model, case, arm) for arm in order)
    return manifest, models, rows


def row(parent, model, case, arm):
    dest = parent / arm
    path = dest / 'result.json'
    identity = {'model': model, 'case': case, 'arm': arm}
    if not path.exists():
        error = parent / f'{arm}-infrastructure.json'
        pending = not error.exists()
        return {**identity, 'pending': pending, 'outcome': 'pending' if pending else 'infrastructure_error',
                'independent_pass': None, 'usage': None, 'failures': [] if pending else [compact(read_json(error)['error'])]}
    result = read_json(path)
    run = result['report'] or {}
    grade = result.get('independent')
    use = result['usage']
    failures = []
    if run.get('outcome') not in ('completed', None):
        failures.append(compact(run.get('message') or run['outcome']))
    if not run:
        failures.append(f'运行未结算，CLI 退出码 {result["cli_exit"]}')
    if grade is not None:
        if 'infrastructure_error' in grade:
            failures.append('裁判基础设施错误：' + compact(grade['infrastructure_error']))
        elif not grade['scope']:
            failures.append('补丁范围：' + compact(grade['scope_reason']))
        else:
            failures.extend(label + '失败' for key, label in CHECKS.items() if grade[key] is False)
    if use['requests_without_receipt'] and use.get('model_errors'):
        errors = Counter(error['kind'] for error in use['model_errors'])
        failures.append('部分请求缺用量回执（' + ', '.join(f'{k}×{v}' for k, v in sorted(errors.items())) + '）')
    use = {name: use[name] for name in ('requests_started', 'responses_with_usage', 'requests_without_receipt',
                                        'input_tokens', 'output_tokens')}
    if run and use['input_tokens'] + use['output_tokens'] != run['known_tokens']:
        raise ValueError(f'Receipt total differs from CLI report: {model} {case} {arm}')
    return {**identity, 'pending': grade is None, 'outcome': run.get('outcome', 'unsettled'),
            'independent_pass': grade['pass'] if grade is not None else None, 'usage': use,
            'failures': failures, 'events_sha256': result['events_sha256'], 'patch_sha256': result['patch_sha256'],
            'duration_ms': result['duration_ms'], 'source_head': result['source_head'], 'runs_started': result['runs_started'],
            'token_budget_overrun': run.get('token_budget_overrun'), 'estimated_tokens': run.get('estimated_tokens')}


def rollup(rows):
    data = [item for item in rows if item['usage'] is not None]
    return {'arms': len(rows), 'started_arms': sum((item.get('runs_started') or 0) > 0 for item in rows),
            'independent_pass': sum(item['independent_pass'] is True for item in rows),
            'complete_delivery': sum(item['outcome'] == 'completed' and item['independent_pass'] is True for item in rows),
            'false_completion': sum(item['outcome'] == 'completed' and item['independent_pass'] is False for item in rows),
            'pending': sum(item['pending'] for item in rows),
            'input_tokens': sum(item['usage']['input_tokens'] for item in data),
            'output_tokens': sum(item['usage']['output_tokens'] for item in data),
            'unknown_receipts': sum(item['usage']['requests_without_receipt'] for item in data),
            'overrun_arms': sum((item.get('token_budget_overrun') or 0) > 0 for item in rows)}


def verify_pairs(rows):
    starts = Counter(item.get('runs_started') for item in rows)
    for left, right in zip(rows[::2], rows[1::2]):
        if left.get('source_head') != right.get('source_head') and left.get('source_head') and right.get('source_head'):
            raise ValueError(f"Mismatched initial commit: {left['model']} {left['case']}")
    if any(count > 1 for count in starts if count is not None):
        raise ValueError('An arm started more than one run.')


def markdown(manifest, aggregates, rows):
    text = ['# 三模型六题同预算付费对照', '',
            '独立补丁通过和运行结案分别计数。实报 token 直接求和自供应商回执，缺回执另计。', '',
            f"单次上限 {manifest['budget']['max_tokens']:,} 累计 token。每个模型、题目与循环组合只分配一次 Run。", '',
            '| 模型 | 循环 | 独立通过 | 完整交付 | 误报完成 | 输入 token | 输出 token | 缺回执 |',
            '| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |']
    for model, arms in aggregates.items():
        for arm, row in arms.items():
            text.append(f"| {model} | {arm} | {row['independent_pass']}/{row['arms']} | {row['complete_delivery']}/{row['arms']} | {row['false_completion']} | {row['input_tokens']:,} | {row['output_tokens']:,} | {row['unknown_receipts']} |")
    text.extend(['', '## 逐题结果', '',
                 '| 模型 | 题目 | 循环 | 运行终态 | 独立验收 | 实报输入 / 输出 | 缺回执 | 失败原因 |',
                 '| --- | --- | --- | --- | --- | ---: | ---: | --- |'])
    for row in rows:
        usage = row['usage']
        tokens = f"{usage['input_tokens']:,} / {usage['output_tokens']:,}" if usage is not None else '待核对'
        missing = usage['requests_without_receipt'] if usage is not None else '—'
        decision = {True: '通过', False: '失败', None: '未评分'}[row['independent_pass']]
        failure = '。'.join(row['failures']) or '—'
        text.append(f"| {row['model']} | {row['case']} | {row['arm']} | {row['outcome']} | {decision} | {tokens} | {missing} | {failure} |")
    return '\n'.join(text) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('run', type=Path)
    parser.add_argument('--json', type=Path)
    parser.add_argument('--markdown', type=Path)
    args = parser.parse_args()
    manifest, models, rows = collect(args.run)
    verify_pairs(rows)
    aggregates = {model: {arm: rollup([row for row in rows if row['model'] == model and row['arm'] == arm])
                         for arm in ('jiguang', 'minimal')} for model in models}
    result = {'manifest': manifest, 'totals': rollup(rows), 'models': aggregates, 'trials': rows}
    if args.json:
        write_json(args.json, result)
    if args.markdown:
        args.markdown.write_text(markdown(manifest, aggregates, rows))
    print(result['totals'])


if __name__ == '__main__':
    main()
