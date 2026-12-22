#!/usr/bin/env python3
"""Compare Zword Qt metadata against moc JSON and original symbol addresses."""
import argparse
import json
from pathlib import Path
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


def check_scale(body_path, sdk, out):
    # This test builds only the local Panel fixture. Never compile arbitrary
    # project output. Restrict the recovered body to straight-line integer
    # expressions and known names before passing it to the host compiler.
    text = body_path.read_text()
    code = '\n'.join(line for line in text.splitlines() if not line.startswith('//'))
    signature = r'uint64_t Gallery::Inspector::scale\(uint64_t (?:rdi|x0), uint32_t (?:rsi|x1), uint32_t (?:rdx|x2)\) \{\n(.+)\n\}'
    match = re.fullmatch(signature, code, re.DOTALL)
    if not match or len(code) > 2048:
        raise ValueError('unexpected scale signature')
    lines = match[1].splitlines()
    for i, line in enumerate(lines):
        start = 'return ' if i == len(lines) - 1 else f'uint32_t v{i + 1} = '
        if not line.strip().startswith(start) or not line.endswith(';'):
            raise ValueError('expected only temporaries and a return')
        expr = line.strip()[len(start):-1]
        if not re.fullmatch(r'(?:0x[0-9a-f]+|[0-9]+|v[0-9]+|rsi|rdx|x1|x2|u?int32_t|[ &|^()<>?:+*=-])+', expr):
            raise ValueError('unexpected operation in scale')
    # The original method has a C++ this receiver. The recovered form names
    # the unused receiver explicitly. Preserve the arithmetic verbatim.
    harness = out / 'ScaleCheck.cpp'
    harness.write_text('''#include <cstdint>
#include <iostream>
namespace Inferred {
namespace Gallery { struct Inspector { static uint64_t scale(uint64_t, uint32_t, uint32_t); }; }
''' + code + '''
}
#include "Panel.hpp"
int main() {
    Gallery::Inspector panel;
    int a, b;
    while (std::cin >> a >> b) {
        auto native = panel.scale(a, b);
        auto inferred = Inferred::Gallery::Inspector::scale(0, a, b);
        if (native < 0 || static_cast<uint64_t>(native) != inferred) return 1;
        std::cout << native << '\\n';
    }
}
''')
    source = Path(__file__).resolve().parent
    framework = str(sdk / 'lib')
    program = out / 'ScaleCheck'
    subprocess.run(['xcrun', 'clang++', '-std=c++17', '-O2', '-I', source, '-F' + framework,
                    '-framework', 'QtCore', '-Xlinker', '-rpath', '-Xlinker', framework,
                    source / 'Panel.cpp', out / 'moc_Panel.cpp', harness, '-o', program], check=True)
    edge = [-(2**31), -101, -1, 0, 1, 2, 4, 5, 6, 99, 100, 101, 2**31 - 1]
    rng = random.Random(2026)
    cases = [(a, b) for a in edge for b in edge]
    cases += [(rng.randrange(-200, 201), rng.randrange(-10, 11)) for _ in range(4096)]
    data = ''.join(f'{a} {b}\n' for a, b in cases)
    result = subprocess.check_output([program], input=data, text=True)
    assert [int(x) for x in result.splitlines()] == [
        max(0, min(a, 100)) * max(1, min(b, 5)) for a, b in cases]
    print('scale behavior on the host:', len(cases), 'matches, 1 of 10 reflected methods tested')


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
    named = analyze(source_image, 'Named', '--filter', 'Inspector', '--method', 'scale')
    data = json.loads((named / 'index.json').read_text())
    scale = next(m for m in data['declarations'][0]['methods'] if m['name'] == 'scale')
    assert scale['code_kind'] == 'method'
    assert int(scale['target'], 16) == symbol_table['__ZN7Gallery9Inspector5scaleEii']
    assert (named / scale['body_path']).is_file()
    print(args.arch, 'repeat, no overwrite, overload, declaration-only, exact symbol checks passed')
    check_scale(named / scale['body_path'], args.qt_sdk.resolve(), out)


if __name__ == '__main__':
    main()
