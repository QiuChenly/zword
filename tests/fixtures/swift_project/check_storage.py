#!/usr/bin/env python3
"""Compile local Darwin fixtures and check storage and inferred Swift expressions."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import struct
import subprocess

HERE = Path(__file__).resolve().parent
check_bridges = runpy.run_path(str(HERE / 'check.py'))['check_bridges']
TYPES = {'active': 'Swift.Bool', 'titles': 'Swift.Dictionary<Swift.Int, Swift.String>',
         'selection': 'Swift.Set<Swift.String>'}
COMPOSITE_TYPES = {
    'empty': '()',
    'pair': '(left: Swift.Int, right: Swift.Int)',
    'target': 'Swift.Optional<__C.NSObject & RecordShapes.Marker>',
    'collection': 'Swift.Array<(Swift.Int, Swift.String)>',
}


def wrong_provider_bytes(original):
    # Change only the provider path in a private, never executed fixture copy.
    # All symbol names and code remain identical, including the constructor.
    provider = b'/usr/lib/swift/libswiftSynchronization.dylib'
    if original.count(provider) != 1:
        raise ValueError('expected exactly one Synchronization provider')
    return original.replace(provider, provider.replace(b'Sync', b'Fake'))


def export_project(tool, image, store, project, *options):
    subprocess.run([tool, 'swift-project', image, '--store', store, '--budget-ms', '60000',
                    '--output', project, *options], check=True, stdout=subprocess.DEVNULL)


def export_wrong_provider(tool, out, image, *options):
    altered = out / 'OtherProvider.dylib'
    altered.write_bytes(wrong_provider_bytes(image.read_bytes()))
    export_project(tool, altered, out / 'negative-store', out / 'OtherProvider', *options)


def check_wrong_provider(tool, out, image, arch):
    export_wrong_provider(tool, out, image)
    data = json.loads((out/'OtherProvider'/'index.json').read_text())
    assert data['architecture'] == arch
    fields, = [c['fields'] for c in data['declarations'] if c['name'] == 'FieldStore.Snapshot']
    assert len(fields) == len(TYPES) and {f['name'] for f in fields} == TYPES.keys()
    for field in fields:
        ty = field['type_name']
        assert ty['state'] == 'swift_partial' and ty['mangled'].startswith('\\x09{'), ty
        assert 'demangled' not in ty and 'accessor' not in ty, ty
    print(arch, 'unexpected provider rejected', len(fields), '/', len(TYPES))


def store_negatives(original, limits):
    # These thin test dylibs map __TEXT at zero. Follow and verify the relative
    # references before changing one fact at a time in a never-executed copy.
    def relative(pos):
        return pos + struct.unpack_from('<i', original, pos)[0]

    desc = relative(int(limits['descriptor'], 16) + 16)
    stride, count = struct.unpack_from('<HI', original, desc + 10)
    assert stride >= 12 and count == len(limits['fields'])
    offset, = [desc + 16 + i * stride for i, f in enumerate(limits['fields']) if f['name'] == 'maximum']
    assert original.startswith(b'maximum\0', relative(offset + 8)) and original[offset] & 2
    immutable = bytearray(original)
    immutable[offset] &= ~2
    yield 'Immutable', immutable
    ty = relative(offset + 4)
    assert original.startswith(b'Si\0', ty)
    floating = bytearray(original)
    floating[ty:ty+2] = b'Sd'  # Double has the same width as Int.
    yield 'Floating', floating
    core = b'/usr/lib/swift/libswiftCore.dylib'
    assert original.count(core) == 1
    yield 'OtherCore', original.replace(core, core.replace(b'Core', b'Fake'))


def check_constant_store(tool, out, image, classes, info, negatives):
    limits, runtime = classes['FieldStore.Limits'], classes['Limits']
    method, = [m for m in limits['methods'] if m['method'] == info['method']]
    assert method['kind'] == 'method' and method['instance'] and not method['async']
    view = info['source_view']
    assert method['source_view'] == view and view['entry'] == method['target'] == info['target']
    assert view['basis'] == 'swift_constant_store_ir' and view['slot'] == method['slot']
    assert view['swift_descriptor'] == limits['descriptor'] and view['owner_address'] == runtime['descriptor']
    assert view['owner'] == limits['runtime_name'] == runtime['runtime_name']
    assert view['name'] == f"{limits['name']}.{info['method']}"
    assert view['expression'] == 'self.maximum = 0' and view['signature_inferred'] is False
    assert 'signature unknown' in view['text'] and 'func ' not in view['text']
    listing = (out / 'Project' / limits['path']).read_text()
    assert f"func {info['method']}(...) {{\n        self.maximum = 0\n    }}" in listing
    assert '\n    self.maximum = 0' not in listing
    assert view['constant'] == {'literal': '0', 'signed': True, 'bits': 64}
    assert view['field_type'] == 'Swift.Int' and (view['offset'], view['size']) == (32, 8)
    store, = view['instructions']
    call, = view['calls']
    assert call['symbol'] == '_swift_beginAccess' and int(view['entry'], 16) < int(call['instruction'], 16) < int(store, 16)
    assert view['field_access'] == {'operation': 'write', 'field': 'maximum', 'offset': 32,
                                    'size': 8, 'instruction': store}
    assert 'branch' not in view and 'ownership_helper' not in view
    if not negatives:
        return
    for name, changed in store_negatives(image.read_bytes(), limits):
        altered, project = out / f'{name}.dylib', out / name
        altered.write_bytes(changed)
        subprocess.run([tool, 'swift-project', altered, '--store', out/'negative-store',
                        '--filter', limits['name'], '--method', info['method'], '--budget-ms', '60000',
                        '--output', project], check=True, stdout=subprocess.DEVNULL)
        row, = json.loads((project / 'index.json').read_text())['implementations']
        assert row['target'] == info['target'] and row['method'] == info['method'] and row['complete_text'], name
        assert (project / row['body_path']).is_file() and 'source_view' not in row and 'source_path' not in row, name


def build_image(out, target, module, source, *objects):
    image = out / 'Sample.dylib'
    subprocess.run(['xcrun', 'swiftc', '-target', target, '-emit-library', '-O', '-whole-module-optimization',
                    '-gnone', '-Xlinker', '-dead_strip', '-module-name', module, HERE / source, *objects,
                    '-o', image], check=True)
    subprocess.run(['xcrun', 'strip', '-S', '-x', image], check=True)
    subprocess.run(['xcrun', 'codesign', '--force', '--sign', '-', image], check=True)
    return image


def composite_fields(project, arch, image):
    data = json.loads((project / 'index.json').read_text())
    if data['architecture'] != arch or data['binary_id'] != hashlib.sha256(image).hexdigest():
        raise ValueError(f'wrong composite input for {arch} in {project}')
    attempted = data.get('methods_attempted')
    if type(attempted) is not int or attempted != 0 or data.get('implementations') != []:
        raise ValueError(f'expected declarations only for {arch} in {project}')
    cls, = (c for c in data['declarations'] if c['name'] == 'RecordShapes.CompositeStorage')
    fields = cls['fields']
    if (cls['kind'] != 'class' or len(fields) != len(COMPOSITE_TYPES)
            or {f['name'] for f in fields} != COMPOSITE_TYPES.keys() or any(f['is_var'] is not False for f in fields)):
        raise ValueError(f'unexpected composite fields in {project}')
    return {f['name']: f['type_name'] for f in fields}


def composite_counts(out, arch, deployment):
    # Recheck both exports against the exact same thin input except for the provider.
    image = (out / 'Sample.dylib').read_bytes()
    fields = composite_fields(out / 'Project', arch, image)
    rejected = composite_fields(out / 'OtherProvider', arch, wrong_provider_bytes(image))
    for name, inner in COMPOSITE_TYPES.items():
        label = f'{arch}-{deployment} CompositeStorage.{name}'
        ty = fields[name]
        if ty['state'] != 'swift' or ty.get('demangled') != f'Synchronization.Mutex<{inner}>':
            raise ValueError(f'{label}: unexpected type {ty}')
        proof = ty.get('accessor', {})
        if (any(type(proof.get(k)) is not int or not 0 < proof[k] < len(image)
                for k in ('function', 'helper', 'type_ref', 'length'))
                or proof['function'] == proof['helper'] or ty['mangled'] != f"\\x09{{{proof['function']:#x}}}"
                or proof.get('constructor') != ('Synchronization.Mutex' if deployment == 13 else None)):
            raise ValueError(f'{label}: invalid accessor {proof}')
        # Only the macOS 13 empty tuple uses the imported _$sytN address point + 8.
        # Other paths use relative records in __TEXT, mapped at zero in these thin images.
        if deployment == 13 and name == 'empty':
            if 'record' in proof or proof.get('metadata_offset') != 8 or proof['length'] != len('yt'):
                raise ValueError(f'{label}: invalid imported tuple metadata {proof}')
        else:
            record = proof.get('record')
            if 'metadata_offset' in proof or type(record) is not int or not 0 < record <= len(image) - 8:
                raise ValueError(f'{label}: invalid type record {proof}')
            delta, length = struct.unpack_from('<iI', image, record)
            if (record + delta, length) != (proof['type_ref'], proof['length']):
                raise ValueError(f'{label}: inconsistent type record')
        other = rejected[name]
        if (other['state'] != 'swift_partial' or other['mangled'] != ty['mangled']
                or 'accessor' in other or 'demangled' in other):
            raise ValueError(f'{label}: unexpected provider accepted {other}')
    return [len(fields), len(COMPOSITE_TYPES)], [len(rejected), len(COMPOSITE_TYPES)]


def build_composite(tool, work, arch, deployment):
    # Keep this image outside the original Storage method inventory.
    out = work / f'{arch}-{deployment}' / 'Composite'
    out.mkdir()
    image = build_image(out, f'{arch}-apple-macos{deployment}.0', 'RecordShapes', 'CompositeStorage.swift')
    export_project(tool, image, work / 'store', out / 'Project', '--method-limit', '0')
    export_wrong_provider(tool, out, image, '--method-limit', '0')
    (resolved, total), (rejected, count) = composite_counts(out, arch, deployment)
    print(f'{arch}-{deployment} composite mutex {resolved} / {total}, wrong provider rejected {rejected} / {count}')


def build(tool, work, arch, deployment):
    out = work / f'{arch}-{deployment}'
    out.mkdir()
    target = f'{arch}-apple-macos{deployment}.0'
    obj, project = out / 'Storage.o', out / 'Project'
    subprocess.run(['xcrun', 'clang', '-target', target, '-O2', '-fobjc-arc', '-c', HERE/'Storage.m', '-o', obj], check=True)
    image = build_image(out, target, 'FieldStore', 'Storage.swift', obj)
    export_project(tool, image, work / 'store', project)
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
        assert 'metadata_offset' not in proof, proof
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
                                ('method_7', 'maximum', 'min(arg1, self.maximum)'),
                                ('method_8', 'maximum', 'self.maximum = 0')]:
        info = methods[method]
        view = info['source_view']
        assert view['field'] == field and view['kind'] == 'swift_method'
        if method == 'format:':
            assert view['basis'] == 'swift_string_bridge_ir' and info['method_view'] == view
            assert view['calls'][-1]['symbol'] == '_objc_autoreleaseReturnValue'
            assert len(view['calls']) == 8 and view['size'] == 16
        elif method == 'method_7':
            assert view['basis'] == 'swift_integer_cfg' and view['branch']['operation'] == 'min'
        else:
            check_constant_store(tool, out, image, classes, info, negatives=deployment == 13)
        direct = [tool, 'decompile', image, info['target'], '--store', out / f"cold-{field}-{info['target']}"]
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
            build_composite(args.zword.resolve(), args.work.resolve(), arch, deployment)
        callback_accesses(args.zword.resolve(), args.work.resolve(), arch)


if __name__ == '__main__':
    main()
