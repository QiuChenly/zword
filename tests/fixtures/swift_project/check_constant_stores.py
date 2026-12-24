#!/usr/bin/env python3
"""Check Swift constant writes in two optimized, stripped Darwin libraries, without loading them."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess

SOURCE = Path(__file__).with_name('ConstantStores.swift').resolve()
OWNER = 'CounterKit.Meter'
FIELDS = {
    'count': ('Swift.Int', 16), 'balance': ('Swift.Int64', 24),
    'flags': ('Swift.UInt', 32), 'ticket': ('Swift.UInt64', 40),
}
# Use Python integers throughout. In particular, the last two UInt values
# differ by one but would round to the same floating-point number.
STORES = {
    'prime': ('count', 42),
    'adjust': ('count', -37),
    'markMissing': ('count', -1),
    'enableAll': ('flags', 2**64 - 1),
    'clearLowBit': ('flags', 2**64 - 2),
    'lowerBound': ('count', -(2**63)),
    'exactInteger': ('flags', 2**53 + 1),
    'debit': ('balance', -37),
    'lastTicket': ('ticket', 2**64 - 1),
    'firstBalance': ('balance', -(2**63)),
    'nextTicket': ('ticket', 2**53 + 1),
}
SIDE_EFFECTS = {'resetPair', 'resetAndReport', 'resetAndNotify'}
CORE = '/usr/lib/swift/libswiftCore.dylib'
DESCRIPTORS = {'balance': '_$ss5Int64VMn', 'ticket': '_$ss6UInt64VMn'}


def build(out, arch):
    out.mkdir()
    named, image = out / 'Meter.named.dylib', out / 'Meter.dylib'
    # Localize all Swift symbols at link time, then strip that very same image.
    subprocess.run(['xcrun', 'swiftc', '-target', f'{arch}-apple-macos13.0', '-emit-library',
                    '-O', '-whole-module-optimization', '-gnone', '-Xlinker', '-dead_strip',
                    '-Xlinker', '-exported_symbol', '-Xlinker', '_make_meter',
                    '-module-name', 'CounterKit', SOURCE, '-o', named], check=True)
    symbols = subprocess.check_output(['xcrun', 'nm', '-nU', named], text=True)
    names = subprocess.check_output(['xcrun', 'swift-demangle', '--compact'], input=symbols, text=True)
    # Identify the actual method entries, independently of synthetic names and slot order.
    pattern = rf'^([0-9a-fA-F]+) [tT] {re.escape(OWNER)}\.(\w+)\('
    entries = [(name, hex(int(addr, 16))) for addr, name in re.findall(pattern, names, re.M)
               if name not in ('init', '__allocating_init')]
    expected = STORES.keys() | SIDE_EFFECTS
    if (len(entries) != len(expected) or dict(entries).keys() != expected
            or len({pc for _, pc in entries}) != len(entries)):
        raise ValueError(f'{arch} unexpected named methods: {entries}')
    subprocess.run(['xcrun', 'strip', '-S', '-x', '-o', image, named], check=True)
    subprocess.run(['xcrun', 'codesign', '--force', '--sign', '-', image], check=True)
    if subprocess.check_output(['xcrun', 'nm', '-jU', image], text=True).split() != ['_make_meter']:
        raise ValueError(f'{arch} expected only the C factory after stripping')
    listing = subprocess.check_output(['xcrun', 'otool', '-tvV', image], text=True)
    instructions = {int(pc, 16): op.strip() for pc, op in re.findall(r'^([0-9a-fA-F]+)\s+(.+)$', listing, re.M)}
    starts = sorted({int(pc, 16) for pc in re.findall(r'^([0-9a-fA-F]+) [tT] ', symbols, re.M)})
    bodies = {}
    for name, pc in entries:
        start = int(pc, 16)
        end = next(addr for addr in starts if addr > start)
        bodies[name] = {hex(addr): op for addr, op in instructions.items() if start <= addr < end}
    return image, entries, bodies


def wrong_provider(image, symbol, out):
    # Only for these newly built thin images. Keep the symbol table, GOT,
    # reflection text and _swift_beginAccess binding byte-for-byte unchanged.
    raw = bytearray(image.read_bytes())
    pos, fixups, libraries = 32, [], []
    for _ in range(struct.unpack_from('<I', raw, 16)[0]):
        command, size = struct.unpack_from('<II', raw, pos)
        if command == 0x80000034:  # LC_DYLD_CHAINED_FIXUPS
            fixups.append(struct.unpack_from('<I', raw, pos + 8)[0])
        elif command == 0xc:  # LC_LOAD_DYLIB for all dependencies in these fixtures
            start = pos + struct.unpack_from('<I', raw, pos + 8)[0]
            libraries.append(raw[start:raw.index(0, start, pos + size)].decode())
        pos += size
    base, = fixups
    version, _, imports, names, count, form, encoding = struct.unpack_from('<7I', raw, base)
    if (version, form, encoding) != (0, 1, 0):  # DYLD_CHAINED_IMPORT, uncompressed names
        raise ValueError('unexpected fixture import format')
    offsets = []
    for i in range(count):
        entry = base + imports + 4 * i
        word, = struct.unpack_from('<I', raw, entry)
        if raw.startswith(symbol.encode() + b'\0', base + names + (word >> 9)):
            offsets.append(entry)
    # Change only one library ordinal, leaving the other descriptor as a control.
    offset, = offsets
    if raw[offset] != libraries.index(CORE) + 1:
        raise ValueError(f'{symbol} was not bound to Swift Core')
    raw[offset] = libraries.index('/usr/lib/libobjc.A.dylib') + 1
    altered = out / 'OtherProvider.dylib'
    altered.write_bytes(raw)
    return altered


def descriptor_imports(image, wrong_field):
    # dyld_info observes the actual pointer bindings, including in the copies
    # whose unchanged nlist entries still name the original library.
    fixups = subprocess.check_output(['xcrun', 'dyld_info', '-fixups', image], text=True)
    bindings = re.findall(r'__got\s+(0x[0-9a-fA-F]+)\s+bind\s+(\S+)', fixups)
    result = {}
    for field, symbol in {**DESCRIPTORS, 'access': '_swift_beginAccess'}.items():
        provider = 'libobjc' if field == wrong_field else 'libswiftCore'
        slot, = (hex(int(pc, 16)) for pc, target in bindings if target == f'{provider}/{symbol}')
        if field in DESCRIPTORS:
            result[field] = {'slot': slot, 'symbol': symbol,
                             'provider': '/usr/lib/libobjc.A.dylib' if field == wrong_field else CORE}
    return result


def check_instructions(name, arch, body):
    # Verify that optimization retained the writes and the negative controls.
    if arch == 'arm64':
        store = r'str\s+x\d+,\s*\[x20,\s*#(0x[0-9a-f]+|\d+)\]'
        callback, result = r'blr\s+x\d+', r'mov\s+w0,\s*#(?:0x)?7'
    else:
        store = r'movq\s+[^,]+,\s*(0x[0-9a-f]+|\d+)\(%r13\)'
        callback, result = r'callq\s+\*%\w+', r'movl\s+\$(?:0x)?7,\s*%eax'
    writes = [(pc, int(m[1], 0)) for pc, op in body.items() if (m := re.fullmatch(store, op))]
    calls = [pc for pc, op in body.items() if '_swift_beginAccess' in op]
    fields = [STORES[name][0]] if name in STORES else ['count']
    if name == 'resetPair':
        fields.append('balance')
    if len(calls) != len(fields) or [offset for _, offset in writes] != [FIELDS[f][1] for f in fields]:
        raise ValueError(f'{arch} {name} unexpected calls or stores: {body}')
    if name in ('resetAndNotify', 'resetAndReport'):
        extra = callback if name == 'resetAndNotify' else result
        if not any(re.fullmatch(extra, op) for pc, op in body.items() if int(pc, 16) > int(writes[0][0], 16)):
            raise ValueError(f'{arch} {name} missing operation after store: {body}')
    return calls[0], writes[0][0]


def check_view(name, arch, view, method, swift, runtime, evidence):
    field, value = STORES[name]
    ty, offset = FIELDS[field]
    expression = f'self.{field} = {value}'
    label = f'{arch} {name}'
    if (view['basis'] != 'swift_constant_store_ir' or view['kind'] != 'swift_method'
            or view['entry'] != method['target'] or view['slot'] != method['slot']
            or view['swift_descriptor'] != swift['descriptor'] or view['owner_address'] != runtime['descriptor']
            or view['owner'] != runtime['runtime_name'] or view['name'] != f"{OWNER}.{method['method']}"):
        raise ValueError(f'{label} invalid method identity: {view}')
    constant = view['constant']
    if (constant['literal'] != str(value) or constant['bits'] != 64
            or constant['signed'] is not ty.startswith('Swift.Int') or view['expression'] != expression
            or view['signature_inferred'] is not False or 'signature unknown' not in view['text']
            or [s for s in view['text'].splitlines() if s and not s.startswith('//')] != [expression]):
        raise ValueError(f'{label} expected only {expression!r} with unknown signature: {view}')
    call, = view['calls']
    store, = view['instructions']
    access = {'field': field, 'operation': 'write', 'instruction': store, 'offset': offset, 'size': 8}
    if ((view['field'], view['field_type'], view['offset'], view['size']) != (field, ty, offset, 8)
            or view['field_access'] != access or call['symbol'] != '_swift_beginAccess'
            or not int(view['entry'], 16) < int(call['instruction'], 16) < int(store, 16)
            or (call['instruction'], store) != evidence):
        raise ValueError(f'{label} invalid access evidence: {view}')


def check_project(tool, out, arch, image, entries, instructions, wrong_field=None):
    imports = descriptor_imports(image, wrong_field)
    project = out / 'Project'
    subprocess.run([tool, 'swift-project', image, '--store', out / 'store', '--budget-ms', '60000',
                    '--output', project], check=True, stdout=subprocess.DEVNULL)
    data = json.loads((project / 'index.json').read_bytes())
    digest = hashlib.sha256(image.read_bytes()).hexdigest()
    if data['architecture'] != arch or data['binary_id'] != digest:
        raise ValueError(f'{arch} wrong project input')
    swift, = (c for c in data['declarations'] if c['name'] == OWNER)
    runtime, = (c for c in data['declarations'] if c['name'] == 'Meter')
    fields = {f['name']: f['type_name']['demangled'] for f in swift['fields'] if f['is_var']}
    slots = {f['name']: (f['swift_type'], f['offset']) for f in runtime['ivars'] if f['size'] == 8}
    if fields != {name: ty for name, (ty, _) in FIELDS.items()} or slots != FIELDS:
        raise ValueError(f'{arch} unexpected fields or offsets: {fields}, {slots}')
    methods = [m for m in swift['methods'] if m['kind'] == 'method']
    if len(methods) != len(entries) or {m['target'] for m in methods} != set(dict(entries).values()):
        raise ValueError(f'{arch} stripped vtable does not match the named functions')
    for field, binding in imports.items():
        ty, = (f['type_name'] for f in swift['fields'] if f['name'] == field)
        if ty['mangled'] != f"\\x02{{{binding['slot']}}}":
            raise ValueError(f'{arch} {field} descriptor does not reference its bound slot: {ty}')
    # Require exact recovery of both MOVK writes of 2^53 + 1 on arm64.
    # On x86_64 the four wide constants leave a possible result in RAX.
    unresolved = set()
    if arch == 'x86_64':
        unresolved = {'lowerBound', 'firstBalance', 'nextTicket', 'exactInteger'}
    rejected = {name for name, (field, _) in STORES.items() if field == wrong_field} - unresolved
    listing = (project / swift['path']).read_text()
    recovered = {}
    for name, pc in entries:
        label = f'{image} {name} at {pc}'
        evidence = check_instructions(name, arch, instructions[name])
        method, = (m for m in methods if m['target'] == pc)
        row, = (r for r in data['implementations'] if r['owner'] == OWNER and r['target'] == pc)
        if (method['method'] != row['method'] or not method['instance'] or method['async']
                or not row['complete_text'] or method['body_path'] != row['body_path']):
            raise ValueError(f'{label} missing native method: {row}')
        direct = [tool, 'decompile', image, pc, '--store', out / f'cold-{pc}']
        text = subprocess.check_output(direct + ['--text'], text=True).rstrip()
        detail = json.loads(subprocess.check_output(direct + ['--detail', 'full']))
        native = detail['pseudocode']
        if (detail['binary_id'] != digest or detail['address'] != pc or not detail['complete_text']
                or not native.strip() or native not in (project / row['body_path']).read_text()):
            raise ValueError(f'{label} native body mismatch')
        if name in SIDE_EFFECTS or name in unresolved or name in rejected:
            if ('method_view' in detail or text != native.rstrip()
                    or any(k in r for r in (method, row) for k in ('source_view', 'source_path', 'method_view'))):
                raise ValueError(f'{label} expected explicit native fallback: {row}')
            continue
        if 'source_view' not in row:
            raise ValueError(f'{label} missing swift_constant_store_ir for {STORES[name]}: {row}')
        view = row['source_view']
        check_view(name, arch, view, method, swift, runtime, evidence)
        if view.get('field_type_import') != imports.get(view['field']):
            raise ValueError(f"{label} incorrect type binding: {view.get('field_type_import')}")
        snippet = f"func {row['method']}(...) {{\n        {view['expression']}\n    }}"
        if (method['source_view'] != view or detail['method_view'] != view or text != view['text'].rstrip()
                or snippet not in listing or view['text'] not in (project / row['source_path']).read_text()):
            raise ValueError(f'{label} declaration, export and address lookup disagree')
        recovered[name] = view
    if wrong_field is None:
        print(f'{arch} static Swift constant stores {len(recovered)}/{len(STORES)}, '
              f'unresolved {sorted(unresolved)}, side-effect fallbacks {len(SIDE_EFFECTS)}/{len(SIDE_EFFECTS)}, '
              f'address checks {len(entries)}/{len(entries)}')
    return recovered


def check(tool, out, arch):
    image, entries, instructions = build(out, arch)
    original = check_project(tool, out, arch, image, entries, instructions)
    fallbacks = {}
    for field, symbol in DESCRIPTORS.items():
        folder = out / f'Wrong-{field}'
        folder.mkdir()
        altered = wrong_provider(image, symbol, folder)
        controls = {name: view for name, view in original.items() if view['field'] != field}
        rejected = original.keys() - controls.keys()
        actual = check_project(tool, folder, arch, altered, entries, instructions, field)
        if not rejected or actual != controls:
            raise ValueError(f'{arch} unexpected provider effects for {field}: {sorted(actual)}')
        fallbacks[field] = sorted(rejected)
        print(f'{arch} wrong provider for {symbol} rejected {sorted(rejected)}, '
              f'unchanged controls {len(actual)}/{len(controls)}')
    score = {'architecture': arch, 'binary_id': hashlib.sha256(image.read_bytes()).hexdigest(),
             'recovered': sorted(original), 'unresolved': sorted(STORES.keys() - original.keys()),
             'side_effects_preserved': sorted(SIDE_EFFECTS), 'provider_fallbacks': fallbacks,
             'address_checks': len(entries)}
    (out / 'stores.json').write_text(json.dumps(score, indent=2) + '\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('work', type=Path, help='new output directory')
    args = parser.parse_args()
    args.work.mkdir(mode=0o700)
    for arch in ('x86_64', 'arm64'):
        check(args.zword.resolve(), args.work.resolve() / arch, arch)


if __name__ == '__main__':
    main()
