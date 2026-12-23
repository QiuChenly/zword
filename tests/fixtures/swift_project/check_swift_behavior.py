#!/usr/bin/env python3
"""Compare a fixed set of inferred Swift expressions with a source-built host oracle."""
import argparse
import itertools
import json
from pathlib import Path
import platform
import random
import re
import subprocess

HERE = Path(__file__).resolve().parent
ARCHES = ('x86_64', 'arm64')


def vectors():
    lo, hi = -(1 << 63), (1 << 63) - 1
    edges = [lo, lo + 1, -(1 << 32), -2, -1, 0, 1, 2, (1 << 32), hi - 1, hi]
    integers = list(itertools.product(edges, repeat=2))
    rng = random.Random(1347)
    integers.extend((rng.randint(lo, hi), rng.randint(lo, hi)) for _ in range(1024))
    strings = ['', 'a', 'A', '中文', 'é', 'é', '́', 'a\x00b', '\n\t',
               '👩🏽‍💻', '🇯🇵', 'مرحبا', 'x' * 15, 'y' * 16, 'z' * 17, '中' * 128]
    return {'integers': integers, 'strings': list(itertools.product(strings, repeat=2))}


def reference(output, inputs):
    exe = output / 'SwiftOracle'
    sources = [HERE / f'{name}.swift' for name in ('Models', 'Engine', 'Runner', 'Storage', 'BehaviorOracle')]
    subprocess.run(['xcrun', 'swiftc', '-O', '-parse-as-library', '-D', 'MIXED', '-D', 'BEHAVIOR_ORACLE',
                    '-module-name', 'StudioOracle', *sources, '-o', exe], check=True, timeout=120)
    return json.loads(subprocess.check_output([exe], input=json.dumps(inputs).encode(), timeout=30))


def evaluate(text, field, operation):
    # Accept a tiny grammar, including alternate operations that would produce
    # wrong answers. Never compile, import or execute a recovered fragment.
    text = ' '.join(text.split())
    slot = 'self.' + field
    if operation == 'bound':
        match = re.fullmatch(r'func method_\d+\(_ arg1: Int\) -> Int \{ if arg1 (<|<=|>=|>) 0 '
                             r'\{ return 0 \} return (min|max)\(arg1, (self\.\w+)\) \}', text)
        if match and match[3] == slot:
            combine = {'min': min, 'max': max}[match[2]]
            return lambda old, arg: 0 if {'<': arg < 0, '<=': arg <= 0, '>=': arg >= 0, '>': arg > 0}[match[1]] else combine(arg, old)
    if operation == 'store':
        match = re.fullmatch(rf'{re.escape(slot)} = (-?\d{{1,20}})', text)
        if match and -(1 << 63) <= int(match[1]) < (1 << 63):
            return lambda old, arg: int(match[1])
    if operation == 'getter' and text == f'get {{ return {slot} }}':
        return lambda old, arg: old
    if operation == 'setter' and text == f'set {{ {slot} = newValue }}':
        return lambda old, arg: arg
    if operation == 'append':
        match = re.fullmatch(r'func \w+\(_ arg1: String\) -> String \{ return (\S+) \+ (\S+) \}', text)
        if match and {match[1], match[2]} <= {slot, 'arg1'}:
            def concat(old, arg):
                values = {slot: old, 'arg1': arg}
                return values[match[1]] + values[match[2]]
            return concat
    raise ValueError(f'unsupported {operation} expression: {text!r}')


def cases(root, arch):
    base = root / f'swift-{arch}'
    for name in ('Pure', 'Mixed'):
        yield name, base / f'{name}-1', 'board', 'TrailBook.Board', 'budget', 'method_13'
    for deployment in ('13', '15'):
        yield 'Storage-' + deployment, root / 'storage' / f'{arch}-{deployment}' / 'Project', 'limits', 'FieldStore.Limits', 'maximum', 'method_7'


def score(root, arch, inputs, expected):
    rows = []
    for name, folder, key, owner, field, method in cases(root, arch):
        project = json.loads((folder / 'index.json').read_text())
        if project['architecture'] != arch:
            raise ValueError(f'wrong architecture for {folder}')
        def check(cls, label, field, operation, pairs, answers):
            row, = (m for m in project['implementations'] if (m['owner'], m['method']) == (cls, label))
            view = row['source_view']
            basis = {'bound': 'swift_integer_cfg', 'store': 'swift_constant_store_ir'}.get(operation, 'swift_string_bridge_ir')
            bridge = None if operation in ('bound', 'store') else operation
            if view['basis'] != basis or view['field'] != field or view.get('bridge_operation') != bridge:
                raise ValueError(f'unexpected proof for {name} {cls}.{label}')
            compute = evaluate(view['expression'], field, operation)
            wrong = [i for i, (pair, truth) in enumerate(zip(pairs, answers, strict=True)) if compute(*pair) != truth]
            rows.append({'build': name, 'owner': cls, 'method': label, 'entry': row['target'], 'operation': operation,
                         'matches': [len(pairs) - len(wrong), len(pairs)], 'first_mismatch': wrong[0] if wrong else None})
        check(owner, method, field, 'bound', inputs['integers'], expected[key])
        if name.startswith('Storage-'):
            check(owner, 'method_8', field, 'store', inputs['integers'], expected['reset'])
        if name == 'Pure':
            continue
        cls, field, append, key = (('TBPresenter', 'caption', 'decorate:', 'presenter') if name == 'Mixed'
                                  else ('SampleFormatter', 'prefix', 'format:', 'formatter'))
        for index, (label, op) in enumerate([(field, 'getter'), ('set' + field.capitalize() + ':', 'setter'), (append, 'append')]):
            check(cls, label, field, op, inputs['strings'], [row[index] for row in expected[key]])
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fixtures', type=Path, required=True, help='completed Studio verification directory')
    parser.add_argument('--output', type=Path, required=True, help='new folder for the oracle and results')
    args = parser.parse_args()
    summary = json.loads((args.fixtures / 'summary.json').read_text())
    if summary['status'] != 'passed':
        parser.error('requires a passing fixture run')
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    inputs = vectors()
    expected = reference(output, inputs)
    report = {'engine': summary['engine'], 'engine_sha256': summary['engine_sha256'], 'host': platform.machine(),
              'scope': 'evaluated expressions against host source, repeated builds counted separately', 'targets': {}}
    failed = False
    for arch in ARCHES:
        rows = score(args.fixtures, arch, inputs, expected)
        matches, total = (sum(r['matches'][i] for r in rows) for i in range(2))
        passed = sum(r['first_mismatch'] is None for r in rows)
        failed |= passed != len(rows)
        report['targets'][arch] = {'methods': [passed, len(rows)], 'vectors': [matches, total], 'rows': rows}
        print(arch, 'method rows', passed, '/', len(rows), 'host comparisons', matches, '/', total)
    (output / 'swift-behavior.json').write_text(json.dumps(report, indent=2) + '\n')
    return int(failed)


if __name__ == '__main__':
    raise SystemExit(main())
