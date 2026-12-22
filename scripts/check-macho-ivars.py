#!/usr/bin/env python3
"""Compare a complete swift-project tree with Apple tooling on the original image.

macOS, 64-bit little-endian Mach-O, Python 3.10+. Read-only. Prints counts only.
The metric is agreement with the recorded ABI, including an aggregate's outer
name and pointer depth. Typedefs, generic source spelling, member layouts of
opaque aggregates, and Objective-C block signatures are outside this metric.
"""
import argparse
from collections import Counter
from functools import lru_cache
import json
import mmap
from pathlib import Path
import re
import struct
import subprocess


def apple(*args):
    return subprocess.check_output(['xcrun', *args], text=True, errors='replace')


def demangle(names, types=True):
    # Keep each invocation below Darwin's argument limit. Never pass the
    # path to the application to an interpreter or load the target image.
    result = {}
    names = sorted(set(names))
    for start in range(0, len(names), 32):
        batch = names[start:start + 32]
        args = ['swift-demangle', '--compact', '--no-sugar']
        if types:
            args.append('--type')
        lines = apple(*args, '--', *batch).splitlines()
        if len(lines) != len(batch):
            raise ValueError('unexpected number of demangler answers')
        for name, text in zip(batch, lines):
            if text and text != name and '<<' not in text and 'unmangled suffix' not in text:
                result[name] = text
    return result


def apple_ivars(image, path, arch, fixups):
    # The class list is the denominator. Category dumps can repeat classes.
    rows = {}
    active = False
    owner = item = None
    record = stride = 0
    for line in apple('otool', '-ov', '-arch', arch, path).splitlines():
        if line.startswith('Contents of '):
            active = '__objc_classlist)' in line
            continue
        if not active:
            continue
        if match := re.match(r'^[0-9a-fA-F]+\s+(0x[\da-fA-F]+)', line):
            owner = int(match[1], 16)
            item = None
            record = stride = 0
            continue
        parts = line.split(maxsplit=2)
        if len(parts) < 2:
            continue
        key, value = parts[:2]
        if key == 'ivars' and value.startswith('0x'):
            record = int(value, 16) + 8
            stride = 0
        elif key == 'entsize' and value.isdecimal():
            stride = int(value)
        elif key == 'offset' and value.startswith('0x'):
            if stride != 32 or record <= 8:
                raise ValueError('unsupported ivar_list_t format')
            item = {'offset': int(parts[2]) if len(parts) == 3 and parts[2].isdigit() else None}
        elif item is not None:
            if key in ('name', 'type'):
                # otool can show a bind name for a zero pointer on images
                # with chained fixups. Use dyld_info for the actual slot.
                slot = record + (8 if key == 'name' else 16)
                target = fixups.get(slot, int(value, 16))
                item[key] = image.string(target) if target else ''
            elif key == 'size':
                identity = owner, item['name']
                if identity in rows or not owner:
                    raise ValueError('ambiguous or missing Objective-C ivar owner')
                rows[identity] = (int(value), item['offset'], item['type'])
                record += stride
                item = None
    if not rows:
        raise ValueError('no Objective-C ivars in the selected slice')
    return rows


# Decode outer @encode spellings from otool independently of the Rust decoder.
SCALARS = {'c': 'char', 'i': 'int', 's': 'short', 'q': 'long long', 'Q': 'unsigned long long',
           'I': 'unsigned int', 'C': 'unsigned char', 'S': 'unsigned short', 'B': 'BOOL',
           'f': 'float', 'd': 'double', 'D': 'long double', 'v': 'void', '*': 'char *',
           '#': 'Class', ':': 'SEL', '@': 'id', '@?': 'id /* block */'}


def objc_type(code, depth=0):
    if not code or depth > 16:
        return None
    if code in SCALARS:
        return SCALARS[code]
    if code[0] in 'Ar^':
        inner = objc_type(code[1:], depth + 1)
        if inner is None:
            return None
        if code[0] == '^':
            return inner + ('*' if inner.endswith('*') else ' *')
        return ('const ' if code[0] == 'r' else '_Atomic ') + inner
    if m := re.fullmatch(r'\[(\d+)(.+)\]', code):
        child = objc_type(m[2], depth + 1)
        return f'{child}[{m[1]}]' if child else None
    if m := re.fullmatch(r'@"([^"<>]*)((?:<[^<>]+>)*)"', code):
        return (m[1] or 'id') + m[2].replace('><', ', ') + (' *' if m[1] else '')
    if m := re.fullmatch(r'\{([^=}]*)(?:=.*)?\}', code):
        if m[1] in ('', '?'):
            return 'struct /* anonymous */'
        return 'struct ' + m[1]
    return None


class Slice:
    def __init__(self, data, arch):
        cpu = {'x86_64': 0x01000007, 'arm64': 0x0100000c}[arch]
        base = 0
        if data[:4] == b'\xca\xfe\xba\xbe':
            slices = struct.unpack_from('>I', data, 4)[0]
            if slices > 128:
                raise ValueError('too many slices')
            for i in range(slices):
                kind, _, start, _, _ = struct.unpack_from('>IIIII', data, 8 + 20 * i)
                if kind == cpu:
                    base = start
                    break
        magic, kind, _, _, ncmds = struct.unpack_from('<5I', data, base)
        if (magic, kind) != (0xfeedfacf, cpu) or ncmds > 16384:
            raise ValueError('unsupported or mismatched Mach-O slice')
        self.data = data
        self.arch = arch
        self.segments = []
        pos = base + 32
        for _ in range(ncmds):
            cmd, length = struct.unpack_from('<II', data, pos)
            if cmd == 25:
                va, _, fileoff, size = struct.unpack_from('<4Q', data, pos + 24)
                if size:
                    self.segments.append((va, va + size, base + fileoff))
            pos += length

    def read(self, addr, size):
        for start, end, off in self.segments:
            if start <= addr and addr + size <= end:
                pos = off + addr - start
                return self.data[pos:pos + size]
        raise ValueError('unmapped address')

    def word(self, addr):
        return struct.unpack('<I', self.read(addr, 4))[0]

    def relative(self, addr):
        delta = struct.unpack('<i', self.read(addr, 4))[0]
        if not delta:
            raise ValueError('null relative pointer')
        return addr + delta

    def tail(self, addr):
        for start, end, _ in self.segments:
            if start <= addr < end:
                return self.read(addr, min(4096, end - addr))
        raise ValueError('unmapped address')

    def string(self, addr):
        buf = self.tail(addr)
        return buf[:buf.index(0)].decode()


def apple_fixups(path, arch):
    # Apple resolves dyld rebases and imported descriptors. Follow class
    # metadata to the reflection table without using any Zword type strings.
    fixups = {}
    imports = {}
    for line in apple('dyld_info', '-fixups', '-arch', arch, path).splitlines():
        bits = line.split()
        if bits[-1:] == ['[weak-import]']:
            bits.pop()
        if len(bits) != 5 or not bits[2].startswith('0x'):
            continue
        address = int(bits[2], 16)
        if bits[3] == 'rebase' and bits[4].startswith('0x'):
            fixups[address] = int(bits[4], 16)
        elif bits[3] == 'bind' and bits[4].endswith(('Mp', 'Mn')):
            imports[address] = bits[4].rsplit('/', 1)[-1]
    return fixups, imports


def accessor_typeref(image, pc):
    """Use Xcode's disassembler to follow the second argument of a type lookup."""
    import ctypes as c
    lib = c.CDLL(str(Path(apple('--find', 'clang').strip()).parent.parent / 'lib/libLTO.dylib'))
    lib.lto_initialize_disassembler()
    ptr = c.c_void_p
    lib.LLVMCreateDisasm.argtypes = [c.c_char_p, ptr, c.c_int, ptr, ptr]
    lib.LLVMCreateDisasm.restype = ptr
    lib.LLVMDisasmInstruction.argtypes = [ptr, ptr, c.c_uint64, c.c_uint64, ptr, c.c_size_t]
    lib.LLVMDisasmInstruction.restype = c.c_size_t
    lib.LLVMDisasmDispose.argtypes = [ptr]
    lib.LLVMDisasmDispose.restype = None
    decoder = lib.LLVMCreateDisasm((image.arch + '-apple-darwin').encode(), None, 0, None, None)
    if not decoder:
        raise ValueError('missing LLVM decoder')
    try:
        buf = c.create_string_buffer(256)
        code = c.create_string_buffer(image.read(pc, 48))
        pos, page, record = 0, None, None
        while pos < 48:
            n = lib.LLVMDisasmInstruction(decoder, c.addressof(code) + pos, 48 - pos, pc + pos, buf, 256)
            if not n:
                break
            insn = ' '.join(buf.value.decode().split())
            if m := re.fullmatch(r'leaq (-?\d+)\(%rip\), %rsi', insn):
                record = pc + pos + n + int(m[1])
            elif m := re.fullmatch(r'adrp x1, #(-?\d+)', insn):
                page = ((pc + pos) & ~4095) + int(m[1])
            elif page is not None and (m := re.fullmatch(r'add x1, x1, #(\d+)', insn)):
                record = page + int(m[1])
            elif insn.startswith(('b #', 'jmp ')) and record is not None:
                target, length = image.relative(record), image.word(record + 4)
                if 0 < length < 4096 and image.read(target + length, 1) == b'\0':
                    return target
                break
            elif insn.startswith('ret'):
                break
            pos += n
    finally:
        lib.LLVMDisasmDispose(decoder)
    raise ValueError('no verifiable type lookup')


def swift_oracle(image, fixups, imports, owners):
    imported = demangle(imports.values(), types=False)

    @lru_cache(maxsize=32768)
    def nominal(addr):
        parts = []
        for _ in range(32):
            kind = image.word(addr) & 31
            if kind == 1:
                extension = image.string(image.relative(addr + 8))
                parts.append(demangle([extension])[extension])
                return '.'.join(reversed(parts))
            if kind == 2:
                # Private declarations can be nested inside an anonymous
                # context. Only named parents appear in qualified type text.
                addr = image.relative(addr + 4)
                if addr & 1:
                    addr = fixups[addr - 1]
                continue
            if kind not in (0, 3, 16, 17, 18):
                raise ValueError('unsupported context')
            parts.append(image.string(image.relative(addr + 8)))
            if kind == 0:
                return '.'.join(reversed(parts))
            addr = image.relative(addr + 4)
            if addr & 1:
                addr = fixups[addr - 1]
        raise ValueError('too many parents')

    @lru_cache(maxsize=32768)
    def reference(kind, addr):
        if kind == 2 and addr in imports:
            text = imported[imports[addr]]
            m = re.fullmatch(r'(nominal type|protocol) descriptor for (.+)', text)
            if not m:
                raise ValueError('unknown import')
            return m[2], 'P' if m[1] == 'protocol' else 'V'
        if kind in (1, 2):
            target = addr if kind == 1 else fixups[addr]
            return nominal(target), {3: 'P', 16: 'C', 17: 'V', 18: 'O'}[image.word(target) & 31]
        if kind == 12:
            # In contrast to the producer, derive the protocol name from
            # protocol_t alone, without consulting its Swift name pointer.
            proto = fixups[image.relative(addr)]
            raw = image.string(fixups[proto + 8])
            if raw.startswith('_TtP'):
                return demangle([raw], types=False)[raw], 'P'
            return '__C.' + raw, 'P'
        raise ValueError('unsupported symbolic reference')

    @lru_cache(maxsize=4096)
    def accessor(pc):
        return accessor_typeref(image, pc)

    def substitute(addr):
        buf = image.tail(addr)
        if len(buf) >= 6 and buf[0] == 9 and buf[5] == 0:
            addr = accessor(image.relative(addr + 1))
            buf = image.tail(addr)
        parts, tokens = [], {}
        # A symbolic type takes one substitution index. Its textual stand-in
        # takes an identifier and a type per context level. Translate indexed
        # substitutions only while we can account for every prior index.
        indices = []
        expanded = 0
        known_indices = True
        i = 0
        while i < len(buf) and buf[i]:
            op = buf[i]
            if op < 32:
                target = image.relative(addr + i + 1)
                if op in (10, 11) and buf[i+5] in (1, 2) and buf[i+10:i+12] == b'Xj':
                    spelling = image.string(image.relative(target + (4 if op == 10 else 8)))
                    shape = demangle([spelling])[spelling]
                    arg, _ = reference(buf[i+5], image.relative(addr + i + 6))
                    if not shape.endswith(' == A>'):
                        raise ValueError('unsupported constraint')
                    token = f'_{len(tokens):04d}'
                    tokens['__C.' + token] = shape[:-2] + arg + '>'
                    parts.append('So5' + token + 'V')
                    known_indices = False
                    i += 12
                    continue
                name, suffix = reference(op, target)
                # Preserve the context depth so the system demangler binds
                # outer and inner arguments to the right nominal levels.
                components = name.split('.')
                if len(components) < 2 or len(components) > 24:
                    raise ValueError('unsupported nominal context')
                for level, component in enumerate(components[1:]):
                    token = f'_{len(tokens):04d}'
                    if level == 0:
                        tokens['__C.' + token] = components[0] + '.' + component
                        parts.append('So')
                    else:
                        tokens['.' + token] = '.' + component
                    parts.append('5' + token + (suffix if level == len(components) - 2 else 'V'))
                expanded += 2 * (len(components) - 1)
                indices.append(expanded - 1)
                i += 5
            elif op == ord('A') and tokens:
                match = re.match(rb'A([0-9]*)([A-Z])', buf[i:i + 10])
                if not match or not known_indices:
                    raise ValueError('complex indexed substitution')
                idx = indices[match[2][0] - ord('A')]
                if idx >= 26:
                    raise ValueError('large substitution index')
                parts.append('A' + match[1].decode() + chr(ord('A') + idx))
                i += len(match[0])
            elif op == ord('S'):
                code = buf[i:i + (3 if buf[i+1:i+2] == b'c' else 2)]
                if code == b'Sg':
                    indices.append(expanded)
                    expanded += 1
                elif code == b'So' or not code.isalpha():
                    known_indices = False
                parts.append(code.decode('ascii'))
                i += len(code)
            elif 48 <= op <= 57:
                match = re.match(rb'[0-9]+', buf[i:])
                size = int(match[0])
                known_indices = False
                if size > 4096:
                    raise ValueError('long identifier')
                n = len(match[0]) + size
                parts.append(buf[i:i+n].decode('ascii'))
                i += n
            else:
                if op == ord('G'):
                    indices.append(expanded)
                    expanded += 1
                elif op not in b'y_ptcKx':
                    known_indices = False
                parts.append(chr(op))
                i += 1
        if i >= len(buf) or not parts or re.search(rb'So5_\d{4}', buf[:i]):
            raise ValueError('unsupported spelling')
        spelling = ''.join(parts)
        if len(spelling) > 4096 or not spelling.isprintable():
            raise ValueError('unsupported spelling')
        return spelling, tokens

    names, descriptors, pending = {}, {}, {}
    errors = (ValueError, KeyError, UnicodeError, struct.error, IndexError)
    for owner in owners:
        try:
            desc = fixups[owner + 64]
            if image.word(desc) & 31 != 16:
                continue
            fields = image.relative(desc + 16)
            stride = image.word(fields + 8) >> 16
            count = image.word(fields + 12)
            if stride < 12 or count > 65536 or count != image.word(desc + 36):
                continue
            descriptors[owner] = desc
            for i in range(count):
                field = fields + 16 + stride * i
                try:
                    key = owner, image.string(image.relative(field + 8))
                    if key in pending:
                        pending[key] = None
                    else:
                        pending[key] = substitute(image.relative(field + 4))
                except errors:
                    continue
        except errors:
            continue
    resolved = demangle(v[0] for v in pending.values() if v)
    for key, expr in pending.items():
        if expr and expr[0] in resolved:
            spelling, tokens = expr
            text = resolved[spelling]
            for token, value in tokens.items():
                text = text.replace(token, value)
            if not re.search(r'\._\d{4}', text):
                names[key] = text
    return descriptors, names


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', type=Path)
    parser.add_argument('project', type=Path)
    parser.add_argument('--arch', required=True, choices=['x86_64', 'arm64'])
    parser.add_argument('--minimum', type=float, default=99.0, help='minimum matches as a percentage of all ivars')
    args = parser.parse_args()
    if not 0 <= args.minimum <= 100:
        parser.error('minimum must be a percentage between 0 and 100')
    path = args.image.resolve()
    fixups, imports = apple_fixups(path, args.arch)
    with path.open('rb') as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        image = Slice(data, args.arch)
        rows = apple_ivars(image, path, args.arch, fixups)
        descriptors, swift = swift_oracle(image, fixups, imports, {owner for owner, _ in rows})
    index = json.loads((args.project / 'index.json').read_text())
    if index['architecture'] != args.arch:
        raise ValueError('architecture mismatch')
    observed = {}
    for cls in index['declarations']:
        if cls['kind'] == 'objc_class':
            for v in cls['ivars']:
                key = cls['address'], v['name']
                if key in observed:
                    raise ValueError('duplicate ivar in project')
                observed[key] = cls, v
    counts = Counter()
    for key, (size, offset, encoding) in rows.items():
        if key not in observed:
            counts['missing'] += 1
            continue
        cls, field = observed[key]
        is_swift = key[0] in descriptors or cls['swift']
        actual = field.get('swift_type') if is_swift else field.get('decoded_type')
        expected = swift.get(key) if is_swift else objc_type(encoding)
        if not actual or actual == '?':
            counts['unresolved'] += 1
        elif size != field['size'] or (offset is not None and field.get('offset') != offset) or encoding != (field.get('types') or ''):
            counts['record_mismatch'] += 1
        elif is_swift and descriptors.get(key[0]) != int(cls.get('swift_descriptor', '0'), 16):
            counts['descriptor_mismatch'] += 1
        elif expected is None:
            counts['no_reference'] += 1
        elif expected != actual:
            counts['type_mismatch'] += 1
        else:
            counts['swift_match' if is_swift else 'objc_match'] += 1
    extra = len(observed.keys() - rows.keys())
    matched = counts['swift_match'] + counts['objc_match']
    total = len(rows) + extra
    print(json.dumps(dict(counts, total=total, extra=extra, matched=matched,
                          abi_agreement_percent=round(matched * 100 / total, 4)), sort_keys=True))
    if extra or matched * 100 < args.minimum * total:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
