#!/usr/bin/env python3
"""Check two static Objective-C slices against a single native host oracle."""
import argparse
import itertools
import json
import operator
from pathlib import Path
import random
import re
import subprocess

SOURCE = Path(__file__).resolve().with_name('Branching.m')
MERGED = 'settle:limit:'
METHODS = ('quote:limit:', 'change:limit:', MERGED)
NEGATIVE = 'post:limit:'
MASK = (1 << 64) - 1


def build(out, arch):
    out.mkdir()
    image = out / 'Branching.dylib'
    subprocess.run(['xcrun', 'clang', '-target', f'{arch}-apple-macos15', '-O2', '-fobjc-arc',
                    '-dynamiclib', '-framework', 'Foundation', SOURCE, '-o', image], check=True)
    subprocess.run(['xcrun', 'strip', '-S', '-x', image], check=True)
    subprocess.run(['xcrun', 'codesign', '-f', '-s', '-', image], check=True)
    return image


def oracle(work):
    binary = work / 'plan-oracle'
    subprocess.run(['xcrun', 'clang', '-O2', '-fobjc-arc', '-DPLAN_ORACLE', SOURCE,
                    '-framework', 'Foundation', '-o', binary], check=True)
    edges = (0, 1, 2, (1 << 63) - 1, 1 << 63, MASK)
    cases = list(itertools.product(edges, repeat=4))
    rng = random.Random(712)
    cases.extend(tuple(rng.getrandbits(64) for _ in range(4)) for _ in range(1024))
    text = ''.join(' '.join(map(str, row)) + '\n' for row in cases)
    result = subprocess.check_output([binary], input=text, text=True, timeout=30)
    rows = [tuple(map(int, line.split())) for line in result.splitlines()]
    if len(rows) != len(cases) or any(len(row) != len(METHODS) for row in rows):
        raise ValueError('unexpected Plan oracle output')
    return list(zip(cases, rows))


# Parse a single unsigned comparison and two pure, optionally arithmetic arms.
# Generated text never reaches a compiler, shell or Python expression evaluator.
ATOM = r'(arg[12]|self->_fee|self->_balance)'
ARM = re.compile(ATOM + r'(?:\s*([+-])\s*' + ATOM + r')?')
TEST = re.compile(r'(arg[12])\s*(>=|<=|>|<)\s*(arg[12])')
COMPARE = {'>': operator.gt, '>=': operator.ge, '<': operator.lt, '<=': operator.le}


def ungroup(s):
    s = s.strip()
    if s.startswith('(') and s.endswith(')'):
        return s[1:-1].strip()
    return s


def parse(expression):
    if not isinstance(expression, str) or len(expression) > 256:
        raise ValueError('missing or oversized branch expression')
    statement = re.fullmatch(r'\s*return\s+(.+?)\s*;\s*', expression, re.DOTALL)
    if not statement:
        raise ValueError('expected a single return statement')
    # The common addition applies only when parentheses enclose the whole choice.
    merged = re.fullmatch(r'\(([^()]+)\)\s*\+\s*' + ATOM, statement[1])
    choice, addend = merged.groups() if merged else (statement[1], None)
    for body in (choice, ungroup(choice)):
        condition, _, arms = body.partition('?')
        yes, _, no = arms.partition(':')
        test = TEST.fullmatch(ungroup(condition))
        left = ARM.fullmatch(ungroup(yes))
        right = ARM.fullmatch(ungroup(no))
        if test and left and right:
            return test.groups(), left.groups(), right.groups(), addend
    raise ValueError(f'unsupported conditional return: {expression!r}')


def interpret(tree, args):
    values = dict(zip(('self->_fee', 'self->_balance', 'arg1', 'arg2'), args))
    (a, comparison, b), yes, no, addend = tree
    x, operation, y = yes if COMPARE[comparison](values[a], values[b]) else no
    value = values[x]
    if operation is not None:
        value = {'+': operator.add, '-': operator.sub}[operation](value, values[y])
    if addend is not None:
        value += values[addend]
    return value & MASK


def compare(expressions, reference):
    scores, errors = {}, {}
    for i, selector in enumerate(METHODS):
        matches = 0
        try:
            tree = parse(expressions.get(selector))
        except ValueError as error:
            errors[selector] = {'error': str(error)}
        else:
            for args, original in reference:
                actual = interpret(tree, args)
                if actual == original[i]:
                    matches += 1
                elif selector not in errors:
                    errors[selector] = {'inputs': args, 'actual': actual, 'expected': original[i]}
        scores[selector] = [matches, len(reference)]
    return {'methods': scores, 'calls': [sum(n for n, _ in scores.values()), len(reference) * len(METHODS)],
            'first_error': errors}


def check(cli, out, arch, reference):
    image = build(out, arch)
    project, store = out / 'Project', out / 'store'

    def invoke(command, *args):
        return json.loads(subprocess.check_output([cli, command, image, *args, '--store', store,
                                                   '--budget-ms', '60000']))

    invoke('swift-project', '--output', project)
    data = json.loads((project / 'index.json').read_text())
    if data['architecture'] != arch:
        raise ValueError(f'wrong project architecture for {arch}')
    plan, = (d for d in data['declarations'] if d['kind'] == 'objc_class' and d['name'] == 'Plan')
    slots = {field['name']: field['offset'] for field in plan['ivars']}
    if set(slots) != {'_fee', '_balance'} or len(set(slots.values())) != 2:
        raise ValueError(f'unexpected Plan fields: {slots}')
    methods = [m for m in data['implementations'] if m['owner'] == 'Plan']
    by_name = {m['method']: m for m in methods}
    if len(methods) != len(METHODS) + 1 or set(by_name) != {*METHODS, NEGATIVE}:
        raise ValueError(f'unexpected Plan methods: {list(by_name)}')
    expressions, failures = {}, {}
    for selector in (*METHODS, NEGATIVE):
        entry = by_name[selector]
        view = entry.get('method_view') or {}
        if selector != NEGATIVE:
            # The first address query uses LC_FUNCTION_STARTS, without a
            # prepared index or a preceding full-detail request.
            cold = subprocess.check_output([cli, 'decompile', image, entry['target'], '--text',
                                            '--store', out / ('cold-' + entry['target'])], text=True)
            if not view.get('text') or cold.strip() != view['text'].strip():
                failures[selector] = 'cold address query differs from project text'
        direct = invoke('decompile', entry['target'], '--detail', 'full')
        if view.get('entry') != entry['target'] or direct.get('method_view') != view:
            failures[selector] = 'direct and exported method views disagree'
        elif not direct.get('pseudocode') or direct['pseudocode'] not in (project / entry['body_path']).read_text():
            failures[selector] = 'exported body is missing the direct pseudocode'
        elif selector == NEGATIVE:
            if view.get('expression') is not None or (view.get('field_access') or {}).get('expression') is not None:
                failures[selector] = 'conditional store collapsed into an expression'
        else:
            reads = view.get('field_accesses') or []
            if view.get('basis') != 'integer_cfg':
                failures[selector] = f"expected integer_cfg, got {view.get('basis')!r}"
            elif selector == MERGED and (view.get('branch', {}).get('shape') != 'merge' or
                                        not view['branch'].get('merge')):
                failures[selector] = 'missing shared return block'
            elif len(reads) != 2 or {r['field'] for r in reads} != set(slots) or not all(
                    r['operation'] == 'read' and r['size'] == 8 and r['offset'] == slots[r['field']]
                    for r in reads):
                failures[selector] = f'unexpected branch field accesses: {reads}'
            else:
                expressions[selector] = view.get('expression')
    report = compare(expressions, reference)
    report['first_error'].update({name: {'error': error} for name, error in failures.items()})
    report['negative_controls'] = int(NEGATIVE not in failures)
    (out / 'branches.json').write_text(json.dumps(report, indent=2) + '\n')
    print(arch, 'branch comparisons', report['calls'], 'negative controls', report['negative_controls'])
    return not report['first_error']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('work', type=Path)
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(mode=0o700, parents=True, exist_ok=True)
    if any((work / name).exists() for name in ('plan-oracle', 'x86_64', 'arm64')):
        parser.error('choose a fresh work directory to preserve existing outputs')
    reference = oracle(work)
    results = [check(args.zword.resolve(), work / arch, arch, reference) for arch in ('x86_64', 'arm64')]
    if not all(results):
        raise SystemExit(f'branch checks failed, see {work}/<arch>/branches.json')


if __name__ == '__main__':
    main()
