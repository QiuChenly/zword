#!/usr/bin/env python3
"""Compile local Darwin fixtures and check storage and inferred Swift expressions."""
import argparse
import json
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
TYPES = {'active': 'Swift.Bool', 'titles': 'Swift.Dictionary<Swift.Int, Swift.String>',
         'selection': 'Swift.Set<Swift.String>'}


def build(tool, work, arch, deployment):
    out = work / f'{arch}-{deployment}'
    out.mkdir()
    target = f'{arch}-apple-macos{deployment}.0'
    obj, image, project = out / 'Storage.o', out / 'Sample.dylib', out / 'Project'
    subprocess.run(['xcrun', 'clang', '-target', target, '-O2', '-fobjc-arc', '-c', HERE/'Storage.m', '-o', obj], check=True)
    subprocess.run(['xcrun', 'swiftc', '-target', target, '-emit-library', '-O', '-whole-module-optimization',
                    '-gnone', '-Xlinker', '-dead_strip', '-module-name', 'FieldStore', HERE/'Storage.swift', obj,
                    '-o', image], check=True)
    subprocess.run(['xcrun', 'strip', '-S', '-x', image], check=True)
    subprocess.run(['xcrun', 'codesign', '--force', '--sign', '-', image], check=True)
    subprocess.run([tool, 'swift-project', image, '--store', work/'store', '--budget-ms', '60000',
                    '--output', project], check=True, stdout=subprocess.DEVNULL)
    result = json.loads((project/'index.json').read_text())
    classes = {c['name']: c for c in result['declarations']}
    fields = {v['name']: v for v in classes['StoragePacket']['ivars']}
    assert fields['notify']['storage']['kind'] == 'opaque_pointer'
    assert all('decoded_type' not in v for v in fields.values())
    layout = fields['header']['storage']
    assert layout['kind'] == 'anonymous_record'
    assert [(m['name'], m['offset']) for m in layout['members']] == [
        ('version', 0), ('info', 8), ('retain', 16), ('release', 24), ('description', 32)]
    vec = fields['_channels']['storage']
    assert vec['kind'] == 'vector_register' and vec['register'] == ('q0' if arch == 'arm64' else 'xmm0')
    assert vec['getter'] == next(m['imp'] for m in classes['StoragePacket']['methods']['instance']
                                 if m['selector'] == 'channels')
    snapshot = classes['FieldStore.Snapshot']['fields']
    assert {v['name'] for v in snapshot} == TYPES.keys()
    resolved = 0
    for f in snapshot:
        ty = f['type_name']
        assert ty['mangled'].startswith('\\x09{')
        if deployment == 13 and 'demangled' not in ty:
            # Direct deployment-target accessors remain unresolved unless the
            # imported metadata and value-flow proof both identify the type.
            assert ty['state'] == 'swift_partial'
            continue
        assert ty['demangled'] == f"Synchronization.Mutex<{TYPES[f['name']]}>"
        assert ty['accessor']['length'] > 0
        resolved += 1
    assert resolved == (3 if deployment == 15 else 0)
    methods = {m['method']: m for m in result['implementations']}
    for method, field, text in [('format:', 'prefix', 'self.prefix + arg1'),
                                ('method_7', 'maximum', 'min(arg1, self.maximum)')]:
        info = methods[method]
        assert info['source_view']['field'] == field
        assert text in (project / info['source_path']).read_text()
        assert (project / info['body_path']).is_file()
    print(out.name, 'mutex', resolved, '/ 3, storage 3 / 3, expressions',
          sum('source_view' in m for m in result['implementations']), '/', len(result['implementations']))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('work', type=Path)
    args = parser.parse_args()
    args.work.mkdir()
    for arch in ('x86_64', 'arm64'):
        for deployment in (15, 13):
            build(args.zword.resolve(), args.work.resolve(), arch, deployment)


if __name__ == '__main__':
    main()
