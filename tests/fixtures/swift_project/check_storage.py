#!/usr/bin/env python3
"""Compile local Darwin fixtures and check storage and inferred Swift expressions."""
import argparse
import json
from pathlib import Path
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
check_bridges = runpy.run_path(str(HERE / 'check.py'))['check_bridges']
TYPES = {'active': 'Swift.Bool', 'titles': 'Swift.Dictionary<Swift.Int, Swift.String>',
         'selection': 'Swift.Set<Swift.String>'}


def check_wrong_provider(tool, out, image, arch):
    # Change only the provider path in a private, never executed fixture copy.
    # All symbol names and code remain identical, including the constructor.
    provider = b'/usr/lib/swift/libswiftSynchronization.dylib'
    original = image.read_bytes()
    assert original.count(provider) == 1
    altered = out / 'OtherProvider.dylib'
    altered.write_bytes(original.replace(provider, provider.replace(b'Sync', b'Fake')))
    project = out / 'OtherProvider'
    subprocess.run([tool, 'swift-project', altered, '--store', out/'negative-store',
                    '--budget-ms', '60000', '--output', project], check=True, stdout=subprocess.DEVNULL)
    data = json.loads((project/'index.json').read_text())
    assert data['architecture'] == arch
    fields, = [c['fields'] for c in data['declarations'] if c['name'] == 'FieldStore.Snapshot']
    assert len(fields) == len(TYPES) and {f['name'] for f in fields} == TYPES.keys()
    for field in fields:
        ty = field['type_name']
        assert ty['state'] == 'swift_partial' and ty['mangled'].startswith('\\x09{'), ty
        assert 'demangled' not in ty and 'accessor' not in ty, ty
    print(arch, 'unexpected provider rejected', len(fields), '/', len(TYPES))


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
    assert result['architecture'] == arch
    assert len(snapshot) == len(TYPES) and {v['name'] for v in snapshot} == TYPES.keys()
    resolved = 0
    for f in snapshot:
        ty = f['type_name']
        assert ty['mangled'].startswith('\\x09{') and ty['state'] == 'swift', ty
        assert ty['demangled'] == f"Synchronization.Mutex<{TYPES[f['name']]}>"
        proof = ty['accessor']
        assert proof['length'] > 0 and proof['type_ref'] > 0 and proof['function'] > 0
        if deployment == 13:
            assert proof['constructor'] == 'Synchronization.Mutex'
            assert proof['helper'] > 0 and proof['helper'] != proof['function']
            assert ('record' in proof) == (f['name'] != 'active')
        else:
            assert proof['record'] > 0
        resolved += 1
    assert resolved == len(TYPES)
    if deployment == 13:
        check_wrong_provider(tool, out, image, arch)
    check_bridges(project, result, 'SampleFormatter', 'FieldStore.Formatter', 'prefix', 'format:')
    methods = {m['method']: m for m in result['implementations']}
    for method, field, text in [('format:', 'prefix', 'self.prefix + arg1'),
                                ('method_7', 'maximum', 'min(arg1, self.maximum)')]:
        info = methods[method]
        view = info['source_view']
        assert view['field'] == field and view['kind'] == 'swift_method'
        if method == 'format:':
            assert view['basis'] == 'swift_string_bridge_ir' and info['method_view'] == view
            assert view['calls'][-1]['symbol'] == '_objc_autoreleaseReturnValue'
            assert len(view['calls']) == 8 and view['size'] == 16
        else:
            assert view['basis'] == 'swift_integer_cfg' and view['branch']['operation'] == 'min'
        direct = [tool, 'decompile', image, info['target'], '--store', out / f'cold-{field}']
        assert subprocess.check_output(direct + ['--text'], text=True).rstrip() == view['text'].rstrip()
        assert json.loads(subprocess.check_output(direct + ['--detail', 'full']))['method_view'] == view
        assert text in (project / info['source_path']).read_text()
        assert (project / info['body_path']).is_file()
    print(out.name, 'mutex', resolved, '/ 3, storage 3 / 3, expressions',
          sum('source_view' in m for m in result['implementations']), '/', len(result['implementations']))


def callback_accesses(tool, work, arch):
    # Separate input so additional methods never change the original denominator.
    folder = work / f'{arch}-callbacks'
    folder.mkdir()
    image = folder / 'Callbacks.dylib'
    project = folder / 'Project'
    subprocess.run(['xcrun', 'clang', '-target', f'{arch}-apple-macos13', '-O2', '-fobjc-arc',
                    '-DSTORAGE_ACCESS', '-dynamiclib', '-framework', 'Foundation', HERE/'Storage.m',
                    '-o', image], check=True)
    subprocess.run(['xcrun', 'strip', '-S', '-x', image], check=True)
    subprocess.run(['xcrun', 'codesign', '-f', '-s', '-', image], check=True)
    subprocess.run([tool, 'swift-project', image, '--store', work/'store', '--output', project],
                   check=True, stdout=subprocess.DEVNULL)
    data = json.loads((project / 'index.json').read_text())
    assert data['architecture'] == arch
    cls, = (c for c in data['declarations'] if c['name'] == 'StoragePacket')
    fields = {v['name']: v for v in cls['ivars']}
    methods = {m['selector']: m for m in cls['methods']['instance']}
    assert len(methods) == 5 and all('decoded_type' not in v for v in fields.values())
    for name in ('readNotify', 'writeNotify:'):
        assert methods[name]['property'] == 'notification' and methods[name]['backing_ivar'] == 'notify'
    members = fields['header']['storage']['members']
    member, = (m for m in members if m['name'] == 'retain')
    assert member['getter'] == methods['readRetain']['imp'] and member['setter'] == methods['writeRetain:']['imp']
    assert all('getter' not in m and 'setter' not in m for m in members if m != member)
    assert fields['_channels']['storage']['getter'] == methods['channels']['imp']
    header = (project / cls['path']).read_text()
    assert f"read at {member['getter']:#x}, write at {member['setter']:#x}" in header
    print(arch, 'callback access links 4 / 4')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('work', type=Path)
    args = parser.parse_args()
    args.work.mkdir()
    for arch in ('x86_64', 'arm64'):
        for deployment in (15, 13):
            build(args.zword.resolve(), args.work.resolve(), arch, deployment)
        callback_accesses(args.zword.resolve(), args.work.resolve(), arch)


if __name__ == '__main__':
    main()
