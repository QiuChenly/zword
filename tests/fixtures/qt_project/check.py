#!/usr/bin/env python3
"""Compare Zword Qt metadata against moc JSON and original symbol addresses."""
import argparse
import json
from pathlib import Path
import platform
import random
import re
import subprocess


def symbols(image):
    output = subprocess.check_output(['xcrun', 'nm', '-U', image], text=True)
    return {parts[2]: int(parts[0], 16) for line in output.splitlines()
            if len(parts := line.split()) == 3}


def compile_fixture(sdk, arch, out):
    source = Path(__file__).resolve().parent
    framework = '-F' + str(sdk / 'lib')
    moc_file = out / 'moc_Panel.cpp'
    subprocess.run([sdk / 'libexec/moc', framework, '--output-json', source / 'Panel.hpp',
                    '-o', moc_file], check=True)
    source_image, image = out / 'Symbols.dylib', out / 'Panel.dylib'
    subprocess.run(['xcrun', 'clang++', '-std=c++17', '-arch', arch, '-O2', '-g0', '-dynamiclib',
                    '-fvisibility=hidden', '-fvisibility-inlines-hidden', '-Xlinker', '-dead_strip',
                    framework, '-framework', 'QtCore', source / 'Panel.cpp', moc_file,
                    '-o', source_image], check=True)
    subprocess.run(['xcrun', 'strip', '-x', '-S', '-o', image, source_image], check=True)
    subprocess.run(['xcrun', 'codesign', '--force', '--sign', '-', image], check=True)
    assert set(symbols(image)) == {'_galleryFixture'}
    reference = json.loads(Path(str(moc_file) + '.json').read_text())['classes']
    assert {c['qualifiedClassName'] for c in reference} == {'Gallery::Panel', 'Gallery::Inspector'}
    return source_image, image, reference


def compare(project, expected, symbol_table):
    recovered = json.loads((project / 'index.json').read_text())
    declarations = {c['name']: c for c in recovered['declarations']}
    assert len(expected) == len(declarations) == recovered['classes']
    readme = (project / 'README.md').read_text()
    method_count = property_count = enum_count = 0
    for src in expected:
        name = src['qualifiedClassName']
        got = declarations[name]
        assert got['path'] in readme
        header = (project / got['path']).read_text()
        assert name in header
        assert got['superclass'].split('::')[-1] == src['superClasses'][0]['name']
        owner = ''.join(str(len(s)) + s for s in name.split('::'))
        assert got['address'] == symbol_table[f'__ZN{owner}16staticMetaObjectE']
        call = f'__ZN{owner}18qt_static_metacallEP7QObjectN11QMetaObject4CallEiPPv'
        assert got['dispatcher'] == symbol_table[call]
        assert len(got['properties']) == len(src['properties'])
        for p, q in zip(got['properties'], src['properties']):
            assert (p['name'], p['ty']) == (q['name'], q['type'])
            assert got['methods'][p['notify_index']]['name'] == q['notify']
            assert bool(p['flags'] & 1) == bool(q.get('read'))
            assert bool(p['flags'] & 2) == bool(q.get('write'))
            property_count += 1
        assert got['class_info'] == [[x['name'], x['value']] for x in src.get('classInfos', [])]
        assert len(got['enums']) == len(src.get('enums', []))
        for enum, truth in zip(got['enums'], src.get('enums', [])):
            assert (enum['name'], [k for k, _ in enum['keys']]) == (truth['name'], truth['values'])
            assert [v for _, v in enum['keys']] == [2, 5, 8]
            assert bool(enum['flags'] & 2) == truth['isClass']
            enum_count += 1
        rows = [(kind, m) for key, kind in [('signals', 'signal'), ('slots', 'slot'),
                                           ('methods', 'invokable')] for m in src[key]]
        assert len(got['methods']) == len(rows)
        for kind, truth in rows:
            i = truth['index']
            method = got['methods'][i]
            assert (method['local_index'], method['kind'], method['access'], method['name'],
                    method['result']) == (i, kind, truth['access'], truth['name'], truth['returnType'])
            assert [(a['name'], a['ty']) for a in method['arguments']] == [
                (a['name'], a['type']) for a in truth.get('arguments', [])]
            assert method['code_kind'] == 'dispatcher' and int(method['target'], 16) == got['dispatcher']
            if 'invoke' in method:
                invoke = method['invoke']
                assert invoke['relation'] in ('branch_only', 'direct_call', 'tail_jump')
                assert int(invoke['case_pc'], 16) != got['dispatcher']
                assert {'invoke_meta_method', 'case_branch', 'function_starts'} <= set(invoke['evidence'])
                if invoke['relation'] == 'direct_call':
                    assert invoke.get('call_pc') and invoke.get('call_target')
            assert method['body_path'] in readme and method['body_path'] in header
            code = (project / method['body_path']).read_text()
            assert f'Shared {name}::qt_static_metacall' in code
            assert f'[{i}] {kind} ' in code and method['name'] in code
            assert any(line and not line.startswith('//') for line in code.splitlines())
            method_count += 1
    assert (method_count, property_count, enum_count) == (10, 3, 1)
    assert recovered['bodies'] == 2
    print('moc records verified: 2 classes, 10 methods, 3 properties, 1 enum')
    print('nm entries verified: 2 staticMetaObjects, 2 shared dispatchers')


# Order matches the four comparison columns in Behavior.cpp. Identify overloads
# by their moc argument types and independently require the matching nm address.
TARGETS = [
    ('Inspector', 'scale', 'int,int', '__ZN7Gallery9Inspector5scaleEii'),
    ('Panel', 'bounded', 'int', '__ZNK7Gallery5Panel7boundedEi'),
    ('Panel', 'setLevel', 'int', '__ZN7Gallery5Panel8setLevelEi'),
    ('Inspector', 'select', 'int', '__ZN7Gallery9Inspector6selectEi'),
]


def checked_code(text, arch, owner, name):
    # Accept only this fixture's scalar expressions and two slot shapes. A
    # receiver can occur only at a constant index or as the signal receiver.
    code = '\n'.join(line for line in text.splitlines() if not line.startswith('//'))
    this, a, b = ('rdi', 'rsi', 'rdx') if arch == 'x86_64' else ('x0', 'x1', 'x2')
    args = {'scale': f'uint64_t {this}, uint32_t {a}, uint32_t {b}',
            'bounded': f'uint64_t {this}, uint32_t {a}',
            'setLevel': rf'uint32_t \*{this}, uint32_t {a}',
            'select': rf'uint8_t \*{this}, u?int32_t {a}'}
    slot = name in ('setLevel', 'select')
    ret = '(?:void|uint64_t)' if slot else 'uint64_t'
    signature = rf'{ret} Gallery::{owner}::{name}\({args[name]}\)'
    lines = code.splitlines()
    if (len(code) > 2048 or len(lines) < 3 or lines[-1] != '}'
            or not re.fullmatch(signature + r' \{', lines[0])):
        raise ValueError(f'unexpected signature for {name}')
    declaration = lines[0][:-2].replace(f'Gallery::{owner}::', '')
    prefix = f'namespace Gallery::{owner} {{ {declaration}; }}\n'
    body = [line.strip() for line in lines[1:-1]]
    if slot:
        signal, index = ('levelChanged', 'levelIndex') if name == 'setLevel' else ('activeChanged', 'activeIndex')
        call = body.pop().replace(' /* arguments inferred */', '').replace(' /* tail call */', '')
        target = rf'Gallery::{owner}::{signal}\({this}, (?:\(uint32_t\))?v[0-9]+\);'
        if not re.fullmatch(rf'(?:return {target}|{target} return;)', call):
            raise ValueError(f'unexpected signal call in {name}')
        store = re.fullmatch(rf'{this}\[(0x[0-9a-f]+|[0-9]+)\] = v[0-9]+;', body.pop() if body else '')
        if not store or int(store[1], 0) >= 4096:
            raise ValueError(f'unexpected store in {name}')
        prefix += f'constexpr size_t {index} = {store[1]};\n'
        if name == 'setLevel':
            guard = rf'if \(v[0-9]+ == {this}\[{store[1]}\]\) return(?: v[0-9]+)?;'
            if not body or not re.fullmatch(guard, body.pop()):
                raise ValueError('unexpected setLevel guard')
    # Binary operators must have scalar operands on both sides. No arbitrary
    # calls, additional statements, pointer casts or indirect accesses.
    scalar = rf'(?:\((?:u?int32_t\)|uint64_t\))?)*(?:0x[0-9a-f]+|[0-9]+|v[0-9]+|{a}|{b})\)*'
    expression = rf'{scalar}(?: (?:>=|>>|[<>?:*&^+|-]) {scalar})*;'
    for i, line in enumerate(body):
        start = 'return ' if not slot and i == len(body) - 1 else rf'uint(?:8|32)_t v{i + 1} = '
        if not re.fullmatch(start + expression, line):
            raise ValueError(f'unexpected expression in {name}')
    return prefix + code + '\n'


def check_behavior(named, symbol_table, sdk, arch, out):
    project = json.loads((named / 'index.json').read_text())
    assert project['architecture'] == arch
    methods = [(c['name'], m) for c in project['declarations'] for m in c['methods']]
    total = len(methods)
    assert total == 10
    fragments, details = [], {}
    for owner, name, args, symbol in TARGETS:
        method, = [m for cls, m in methods if cls == 'Gallery::' + owner and m['name'] == name
                   and ','.join(a['ty'] for a in m['arguments']) == args]
        if method['code_kind'] != 'method' or int(method['target'], 16) != symbol_table[symbol]:
            raise ValueError(f'expected independent method symbol for {symbol}')
        path = (named / method['body_path']).resolve()
        if not path.is_relative_to(named / 'Implementations'):
            raise ValueError('unexpected method path')
        fragments.append(checked_code(path.read_text(), arch, owner, name))
        details[f'{owner}::{name}({args})'] = {'target': method['target'], 'body_status': method['body_status']}
    (out / 'checked.inc').write_text(''.join(fragments))
    source = Path(__file__).resolve().parent
    framework = str(sdk / 'lib')
    program = out / 'BehaviorCheck'
    subprocess.run(['xcrun', 'clang++', '-std=c++17', '-O2', '-I', source, '-I', out, '-F' + framework,
                    '-framework', 'QtCore', '-Xlinker', '-rpath', '-Xlinker', framework,
                    source / 'Panel.cpp', out / 'moc_Panel.cpp', source / 'Behavior.cpp', '-o', program], check=True)
    edge = [-(2**31), -101, -1, 0, 1, 2, 4, 5, 6, 99, 100, 101, 2**31 - 1]
    rng = random.Random(2026)
    cases = [(a, b) for a in edge for b in edge]
    cases += [(rng.randrange(-200, 201), rng.randrange(-10, 11)) for _ in range(4096)]
    data = ''.join(f'{a} {b}\n' for a, b in cases)
    result = subprocess.check_output([program], input=data, text=True, timeout=30)
    rows = [list(map(int, line.split())) for line in result.splitlines()]
    columns = ['scale', 'bounded', 'level', 'level_count', 'level_value', 'level_at_emit',
               'active', 'active_count', 'active_value', 'active_at_emit']
    if len(rows) != len(cases) or any(len(row) != len(columns) + len(details) for row in rows):
        raise ValueError('incomplete host comparison')
    with (out / 'native.tsv').open('x') as reference:
        print('a', 'b', *columns, sep='\t', file=reference)
        for (a, b), row in zip(cases, rows):
            values = row[len(details):]
            print(a, b, *values, sep='\t', file=reference)
            if values[0] != max(0, min(a, 100)) * max(1, min(b, 5)):
                raise ValueError('native scale differs from the Python reference')
    counts = []
    for i, info in enumerate(details.values()):
        failures = [n for n, row in enumerate(rows) if row[i] != 1]
        counts.append(len(cases) - len(failures))
        info['vectors'] = [counts[-1], len(cases)]
        if failures:
            info['first_mismatch_tsv_line'] = failures[0] + 2
    matching = counts.count(len(cases))
    score = {'architecture': arch, 'host': platform.machine(), 'native_reference': 'native.tsv',
             'named_methods': [sum(m.get('code_kind') == 'method' for _, m in methods), total],
             'baseline': {'methods': [1, total], 'vectors': [counts[0], len(cases)]},
             'host_behavior': {'methods_compared': [len(details), total], 'methods_matching': [matching, total],
                               'vectors': [sum(counts), len(cases) * len(details)]}, 'methods': details}
    (out / 'behavior.json').write_text(json.dumps(score, indent=2) + '\n')
    print('scale behavior on the host:', counts[0], 'matches, 1 of 10 reflected methods tested')
    print(arch, 'host behavior', score['host_behavior'])
    if matching != len(details):
        raise ValueError(f'host behavior differs, see {out / "behavior.json"}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('qt_sdk', type=Path, help='Qt 6 macOS SDK with libexec/moc and lib/QtCore.framework')
    parser.add_argument('output', type=Path, help='new directory in a private location')
    parser.add_argument('--arch', choices=['x86_64', 'arm64'], required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    source_image, image, reference = compile_fixture(args.qt_sdk.resolve(), args.arch, out)
    symbol_table = symbols(source_image)
    cmd = [args.zword.resolve(), 'qt-project', '--store', out / 'store', '--budget-ms', '180000']

    def analyze(binary, folder, *options):
        destination = out / folder
        subprocess.run([*cmd, binary, '--output', destination, *options], stdout=subprocess.DEVNULL, check=True)
        return destination

    # Use the stripped library before opening the independent symbol-bearing
    # build. The fixtures have separate image IDs and no symbol sidecars.
    full = analyze(image, 'Recovered')
    compare(full, reference, symbol_table)
    repeat = analyze(image, 'Repeat')
    files = lambda d: {p.relative_to(d): p.read_bytes() for p in d.rglob('*') if p.is_file()}
    assert files(full) == files(repeat)
    assert subprocess.run([*cmd, image, '--output', full], capture_output=True).returncode != 0
    focused = analyze(image, 'Focused', '--filter', 'Inspector', '--method', 'select(int)')
    data = json.loads((focused / 'index.json').read_text())
    assert data['classes'] == 1 and data['bodies'] == 1
    methods = [m for m in data['declarations'][0]['methods'] if 'body_path' in m]
    assert len(methods) == 1 and methods[0]['name'] == 'select' and methods[0]['arguments'][0]['ty'] == 'int'
    assert methods[0]['code_kind'] == 'dispatcher'
    declarations = analyze(image, 'Declarations', '--method-limit', '0')
    assert not list((declarations / 'Implementations').iterdir())
    named = analyze(source_image, 'Named')
    check_behavior(named, symbol_table, args.qt_sdk.resolve(), args.arch, out)
    print(args.arch, 'repeat, no overwrite, overload, declaration-only, exact symbol checks passed')


if __name__ == '__main__':
    main()
