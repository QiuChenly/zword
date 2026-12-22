#!/usr/bin/env python3
"""Static cross-check of Objective-C accessors and Swift bridges in locally built libraries."""
import argparse
import json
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


def check(cli, out, arch):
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
    negative = {('NumberedShelf','init'), ('Shelf','quantityPlusOne'), ('Shelf','quantityOf:'),
                ('Shelf','reversedItems'), ('Shelf', 'rename:')}
    bodies = {(m['owner'], m['method']):m for m in data['implementations']}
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
    print(arch, 'expressions verified', len(expected), 'negative controls', len(negative),
          'implementation rows', len(data['implementations']))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('work', type=Path)
    args = parser.parse_args()
    args.work.mkdir(mode=0o700)
    for arch in ('x86_64', 'arm64'):
        check(args.zword.resolve(), args.work.resolve()/arch, arch)


if __name__ == '__main__':
    main()
