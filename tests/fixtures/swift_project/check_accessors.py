#!/usr/bin/env python3
"""Static cross-check of Objective-C accessors and Swift bridges in locally built libraries."""
import argparse
import ast
import itertools
import json
import operator
import random
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent


def build(out, arch):
    out.mkdir()
    target = f'{arch}-apple-macos15.0'
    obj, image = out/'Shelf.o', out/'Shelves.dylib'
    subprocess.run(['xcrun', 'clang', '-target', target, '-O2', '-fobjc-arc', '-c',
                    HERE/'Accessors.m', '-o', obj], check=True)
    subprocess.run(['xcrun', 'swiftc', '-target', target, '-O', '-whole-module-optimization',
                    '-gnone', '-emit-library', '-Xlinker', '-dead_strip', '-module-name',
                    'Shelves', HERE/'Bridge.swift', obj, '-o', image], check=True)
    subprocess.run(['xcrun', 'strip', '-S', '-x', image], check=True)
    subprocess.run(['xcrun', 'codesign', '-f', '-s', '-', image], check=True)
    return image


MASK = (1 << 64) - 1


def scalar(node, inputs):
    # Interpret only pure scalar nodes in this fixture. No eval or compiler
    # receives generated text. Apply unsigned word width after each operation.
    if isinstance(node, ast.Name):
        return inputs[node.id]
    if isinstance(node, ast.BinOp):
        op = {ast.Add: operator.add, ast.Sub: operator.sub, ast.Mult: operator.mul}[type(node.op)]
        return op(scalar(node.left, inputs), scalar(node.right, inputs)) & MASK
    if (isinstance(node, ast.Call) and isinstance(node.func, ast.Name)
            and len(node.args) == 2 and not node.keywords):
        fn = {'min': min, 'max': max}[node.func.id]
        return fn(*(scalar(a, inputs) for a in node.args))
    raise ValueError('unexpected expression node')


def oracle(work):
    binary = work/'ledger-oracle'
    subprocess.run(['xcrun', 'clang', '-O2', '-fobjc-arc', '-DLEDGER_ORACLE', HERE/'Accessors.m',
                    '-framework', 'Foundation', '-o', binary], check=True)
    edges = (0, 1, 2, (1 << 63) - 1, 1 << 63, MASK)
    cases = list(itertools.product(edges, repeat=4))
    rng = random.Random(318)
    cases += [tuple(rng.getrandbits(64) for _ in range(4)) for _ in range(1024)]
    text = ''.join(' '.join(map(str, row)) + '\n' for row in cases)
    result = subprocess.check_output([binary], input=text, text=True, timeout=30)
    rows = [tuple(map(int, line.split())) for line in result.splitlines()]
    assert len(rows) == len(cases) and all(len(row) == 5 for row in rows)
    return list(zip(cases, rows))


def compare(comparison, reference):
    expressions = {r['selector']: r['expression'] for r in comparison if r['owner'] == 'Ledger'}
    methods = ('available', 'charge:', 'adjusted:bonus:', 'capped:', 'minimum:')
    trees = []
    for key in methods:
        s = expressions[key].removeprefix('return ').removesuffix(';').replace('self->', '')
        trees.append(ast.parse(s, mode='eval').body)
    matched = [0] * len(methods)
    first_error = {}
    for args, original in reference:
        inputs = dict(zip(('_balance', '_fee', 'arg1', 'arg2'), args))
        for i, tree in enumerate(trees):
            actual = scalar(tree, inputs)
            if actual == original[i]:
                matched[i] += 1
            elif methods[i] not in first_error:
                first_error[methods[i]] = {'inputs': args, 'actual': actual, 'expected': original[i]}
    return {'methods': {name: [hits, len(reference)] for name, hits in zip(methods, matched)},
            'calls': [sum(matched), len(reference) * len(methods)], 'first_error': first_error}


def check(cli, out, arch, reference):
    image = build(out, arch)
    project, store = out/'Project', out/'store'
    # Export before any function sweep, so the bridge cannot depend on a previous lookup.
    def invoke(command, *args):
        return json.loads(subprocess.check_output([cli, command, image, *args, '--store', store,
                                                   '--budget-ms', '60000']))
    invoke('swift-project', '--output', project)
    data = json.loads((project/'index.json').read_text())
    assert data['architecture'] == arch
    classes = {c['name']: c for c in data['declarations'] if c['kind'] == 'objc_class'}
    methods = {m['selector']: m for m in classes['Shelf']['methods']['instance']}
    for selector in ('caption', 'rename:'):
        m = methods[selector]
        assert (m['property'], m['backing_ivar']) == ('title', '_label'), m
        assert 'NSString *' in m['signature'], m
    assert 'backing_ivar' not in methods['items']
    assert methods['items']['signature'] == '- (NSArray *)items'
    assert methods['quantity']['backing_ivar'] == methods['setQuantity:']['backing_ivar'] == '_count'
    assert 'property' not in methods['quantityOf:']
    expected = {('PlainShelf','init'): 'return [super init];', ('Shelf','caption'): 'return self->_label;',
                ('Shelf','quantity'): 'return self->_count;', ('Shelf','setQuantity:'): 'self->_count = arg1;'}
    expected[('Shelf', 'quantityPlusOne')] = 'return self->_count + 1;'
    expected.update({('Ledger', selector): 'return ' + expression + ';' for selector, expression in [
        ('available', 'self->_balance - self->_fee'),
        ('charge:', 'self->_balance - (self->_fee + arg1)'),
        ('adjusted:bonus:', 'self->_balance * arg1 + arg2'),
        ('capped:', 'min(self->_balance, arg1)'),
        ('minimum:', 'max(self->_balance, arg1)'),
    ]})
    negative = {('NumberedShelf','init'), ('Ledger','post:'), ('Shelf','quantityOf:'),
                ('Shelf','reversedItems'), ('Shelf', 'rename:')}
    bodies = {(m['owner'], m['method']):m for m in data['implementations']}
    assert len(bodies) == len(data['implementations']) == 19
    comparison = []
    for key in sorted(expected.keys() | negative | {('Shelf','items')}):
        entry = bodies[key]
        view = entry['method_view']
        assert view['entry'] == entry['target']
        direct = invoke('decompile', entry['target'], '--detail', 'full')
        assert direct.get('method_view') == view, (key, view, direct.get('method_view'))
        assert direct['pseudocode'] in (project/entry['body_path']).read_text()
        if key in expected:
            assert expected[key] in view['text'], (key, view)
            assert entry['source_path'].endswith('.m') and view['text'] in (project/entry['source_path']).read_text()
            text = subprocess.check_output([cli,'decompile',image,entry['target'],'--text','--store',store], text=True)
            assert text.strip() == view['text'].strip(), (key, text)
            if key[0] == 'Ledger' or key[1] == 'quantityPlusOne':
                assert view['basis'] == 'integer_ir' and view['expression'] == expected[key]
                slots = {f['name']: f['offset'] for f in classes[key[0]]['ivars']}
                observed = view['field_accesses']
                assert {f['field'] for f in observed} == {n for n in slots if n in expected[key]}
                assert all(f['size'] == 8 and f['offset'] == slots[f['field']] and
                           f['operation'] == 'read' and int(f['instruction'], 16) >= int(entry['target'], 16)
                           for f in observed)
                comparison.append({'owner':key[0], 'selector':key[1], 'native':direct['pseudocode'],
                                   'expression':view['expression'], 'reads':observed})
        if key in negative:
            assert view['kind'] == 'objc_method' and 'source_path' not in entry, (key, view)
        if key == ('Shelf', 'quantityOf:'):
            assert 'field_access' not in view
        if key == ('Shelf', 'items'):
            assert view['field_access']['field'] == '_contents', view
            assert view['field_access']['operation'] == 'read' and view['field_access']['expression'] is None
        if key == ('PlainShelf', 'init'):
            assert view['owner'] == classes['PlainShelf']['runtime_name'] and view['superclass'] == 'NSObject'
            assert view['implementation'] != view['entry'] and view['evidence']['selector'] == 'init'
            # Reverse navigation requires the direct call index. A sweep alone is insufficient.
            assert invoke('prepare')['status'] == 'ready'
            reverse = invoke('decompile', view['implementation'], '--detail', 'full')
            assert reverse.get('method_view') == view, (arch, reverse.get('method_view'))
    assert len(comparison) == 6
    (out/'readability.json').write_text(json.dumps(comparison, indent=2) + '\n')
    behavior = compare(comparison, reference)
    (out/'ledger.json').write_text(json.dumps(behavior, indent=2) + '\n')
    print(arch, 'integer expression comparisons', behavior['calls'])
    if behavior['first_error']:
        raise ValueError(f'integer expression mismatch, see {out / "ledger.json"}')
    print(arch, 'expressions verified', len(expected), 'negative controls', len(negative),
          'implementation rows', len(data['implementations']))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('work', type=Path)
    args = parser.parse_args()
    args.work.mkdir(mode=0o700)
    reference = oracle(args.work.resolve())
    for arch in ('x86_64', 'arm64'):
        check(args.zword.resolve(), args.work.resolve()/arch, arch, reference)


if __name__ == '__main__':
    main()
