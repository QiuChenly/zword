#!/usr/bin/env python3
"""Independent generic LLDB oracle for the plain self-built sample.

Launches the plain x86_64 target built by build.sh under Xcode's LLDB Python
bindings, stops at any decoded instruction (the `evaluate_features` entry,
found via `nm`, and an interior address from the observed path), captures the
full integer register set and every readable process memory region within a
byte budget, single-steps until the function returns recording PCs, register
maps and memory writes, writes each record in the generic Studio recording
schema, and replays every record through the optional `zword-unicorn`
provider (protocol v2 snapshot replay) while comparing the results.

The program has no observation hook or registered profile: the debugger is
generic and knows only addresses from the static function graph.

Use `xcrun python3 -I -B` on an Intel Mac. Only the freshly built fixture in
this directory is launched.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import select
import subprocess
import sys

HERE = Path(__file__).resolve().parent

# status, days past expiry, grace, seats used, seats allowed, request, expected decision
MATRIX = [
    (6, 2, 3, 4, 5, 31, 0x1103),   # team, offline grace
    (0, 0, 0, 1, 1, 31, 1),
    (1, 0, 0, 1, 1, 31, 7),
    (1, 1, 3, 1, 1, 31, 0x201),
    (2, 0, 0, 5, 5, 31, 15),
    (3, 0, 0, 5, 5, 31, 31),
    (3, 0, 0, 6, 5, 31, 0x401),
    (7, 3, 3, 4, 5, 31, 0x1103),  # grace inclusive
    (7, 4, 3, 4, 5, 31, 0x1201),
    (7, 0, 0, 1, 1, 31, 0x1017),
    (31, 9, 1, 8, 2, 255, 0x800),  # revocation dominates other reasons
    (3, 0, 0, 1, 1, 24, 0x2000),
    (3, 0, 0, 1, 1, 19, 0x2003),
    (19, 0, 0, 1, 1, 31, 0x4001),
    (3, 0, 0, 1, 1, 255, 0x801f),
    (22, 4, 3, 9, 1, 31, 0x5601),
]
CASES = [(s, late | grace << 16, used | limit << 16, request)
         for s, late, grace, used, limit, request, _ in MATRIX]
EXPECTED = dict(zip(CASES, [r[-1] for r in MATRIX]))
RECORD_INPUT = CASES[0]

# Limits mirror the Studio host's snapshot/record request to its observer so
# the oracle exercises the same budgets: 8 MiB per region, 24 MiB in total.
REGION_CAP = 8 * 1024 * 1024
TOTAL_CAP = 24 * 1024 * 1024
MAX_STEPS = 2048
CHUNK = 256 * 1024
PAGE = 4096
STACK_BELOW = 64 * 1024
STACK_ABOVE = 16 * 1024
WATCH_REGION = 4 * 1024 * 1024
WATCH_TOTAL = 8 * 1024 * 1024
WATCH_RATE = 60 * 1024 * 1024  # bytes per second budgeted for per-step watch reads
WATCH_SECONDS = 4.0
FLAG_MASK = 0x8d5
GPRS = ('rax', 'rbx', 'rcx', 'rdx', 'rsi', 'rdi', 'rbp', 'rsp',
        'r8', 'r9', 'r10', 'r11', 'r12', 'r13', 'r14', 'r15')
REGISTER_NAMES = GPRS + ('rip', 'rflags')
LLDB = None


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def dump(file, data):
    file.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n')


def run(*args, **kwargs):
    return subprocess.check_output(args, text=True, timeout=180, **kwargs)


def number(value):
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, str):
        text = value.strip()
        try:
            return int(text, 16) if text.lower().startswith('0x') else int(text, 10)
        except ValueError:
            return None
    return None


def hx(n):
    return hex(n & ((1 << 64) - 1))


# ---------------------------------------------------------------------------
# Static function graph from the CLI: instruction bytes and function bounds.


def load_graph(engine, image, out):
    symbols = {name: int(pc, 16)
               for pc, kind, name in (line.split(maxsplit=2) for line in
                                      run('xcrun', 'nm', '-nU', image).splitlines())
               if kind in ('t', 'T')}
    entry = symbols['_evaluate_features']

    def cli(verb, *args):
        return json.loads(run(engine, verb, '--store', out / 'store', *args))

    digest = hashlib.sha256(image.read_bytes()).hexdigest()
    d = cli('decompile', image, hex(entry), '--detail', 'full',
            '--budget-ms', '60000', '--max-bytes', '1048576')
    check(d['binary_id'] == digest and number(d['address']) == entry, 'wrong image or entry')
    graph = d['graph']
    (out / 'static.c').write_text(d['pseudocode'])
    check(graph['status'] == 'complete' and 0 < graph['instruction_count'] <= 4096,
          f'incomplete graph {graph}')
    code, offset = {}, 0
    while offset is not None:
        page = cli('read', digest, hex(entry), '--artifact-id', graph['artifact_id'],
                   '--limit', '256', '--offset', str(offset))
        check(page['binary_id'] == digest and number(page['address']) == entry
              and page['offset'] == offset and page['artifact_id'] == graph['artifact_id']
              and page['status'] == 'complete', 'stale graph page')
        for block in page['blocks']:
            for ins in block['instructions']:
                pc = ins['address']
                check(pc not in code and pc >= entry, 'unexpected instruction boundary')
                check(len(bytes.fromhex(ins['bytes'])) == ins['size'], 'bad encoding')
                code[pc] = ins
        nxt = page['next_offset']
        check(nxt is None or nxt > offset, 'bad continuation')
        offset = nxt
    check(len(code) == graph['instruction_count'] and entry in code,
          'incomplete instruction table')
    dump(out / 'instructions.json',
         {'binary_id': digest, 'graph': graph, 'instructions': list(code.values())})
    return digest, symbols, code


# ---------------------------------------------------------------------------
# LLDB Python side: registers, memory reads, snapshot, single-step record.


def make_lldb():
    global LLDB
    sys.path.insert(0, run('xcrun', 'lldb', '-P').strip())
    import lldb
    LLDB = lldb
    dbg = lldb.SBDebugger.Create(False)
    dbg.SkipLLDBInitFiles(True)
    dbg.SkipAppInitFiles(True)
    dbg.SetAsync(False)
    return dbg


def read_memory(process, address, size):
    """Bounded chunked read; the readable prefix only."""
    out = bytearray()
    while len(out) < size:
        part = min(CHUNK, size - len(out))
        error = LLDB.SBError()
        data = process.ReadMemory(address + len(out), part, error)
        if not error.Success() or not data:
            break
        out.extend(data)
        if len(data) < part:
            break
    return bytes(out)


def register_values(frame):
    values = {}
    for name in REGISTER_NAMES:
        value = frame.FindRegister(name)
        if value.IsValid() and value.GetError().Success():
            values[name] = value.GetValueAsUnsigned()
        elif name == 'rip':
            values[name] = frame.GetPC()
        else:
            raise ValueError('missing register ' + name)
    return values


def register_json(values):
    return {name: hx(values[name]) for name in REGISTER_NAMES}


def locate(frame, module_uuid):
    """File address of the frame's PC when inside the target module."""
    address = frame.GetPCAddress()
    module = address.GetModule()
    if module.IsValid() and module.GetUUIDString() == module_uuid:
        file_address = address.GetFileAddress()
        if file_address != (1 << 64) - 1:
            return file_address, True
    return frame.GetPC(), False


def module_ranges(target, module):
    ranges = []
    for index in range(module.GetNumSections()):
        section = module.GetSectionAtIndex(index)
        if not section.IsValid():
            continue
        load = section.GetLoadAddress(target)
        size = section.GetByteSize()
        if load == (1 << 64) - 1 or size == 0:
            continue
        ranges.append((load, load + size))
    return ranges


def perm_of(info):
    return ('r' if info.IsReadable() else '-') + \
           ('w' if info.IsWritable() else '-') + \
           ('x' if info.IsExecutable() else '-')


def capture_snapshot(process, frame, target, module, module_uuid):
    registers = register_json(register_values(frame))
    pc, _ = locate(frame, module_uuid)
    ranges = module_ranges(target, module)
    stack_pointers = []
    for index in range(process.GetNumThreads()):
        thread = process.GetThreadAtIndex(index)
        candidate = thread.GetFrameAtIndex(0) if thread.IsValid() else None
        if candidate and candidate.IsValid():
            value = candidate.FindRegister('rsp')
            if value.IsValid() and value.GetError().Success():
                stack_pointers.append(value.GetValueAsUnsigned())

    listed = process.GetMemoryRegions()
    regions = []
    for index in range(listed.GetSize()):
        info = LLDB.SBMemoryRegionInfo()
        if not listed.GetMemoryRegionAtIndex(index, info):
            continue
        base, end = info.GetRegionBase(), info.GetRegionEnd()
        if end <= base:
            continue
        name = info.GetName()
        regions.append({
            'base': base, 'end': end, 'perm': perm_of(info),
            'name': name if isinstance(name, str) else '',
            'readable': info.IsReadable(), 'writable': info.IsWritable(),
            'executable': info.IsExecutable(), 'data': b'', 'truncated': False,
        })
    regions.sort(key=lambda r: r['base'])

    def on_stack(region):
        if 'stack' in region['name'].lower():
            return True
        return any(region['base'] <= sp < region['end'] for sp in stack_pointers)

    def in_module(region):
        return any(region['base'] < hi and lo < region['end'] for lo, hi in ranges)

    order, queued = [], set()

    def enqueue(match):
        for index, region in enumerate(regions):
            if region['readable'] and index not in queued and match(region):
                queued.add(index)
                order.append(index)

    enqueue(on_stack)                       # stacks first
    enqueue(in_module)                      # target module image
    enqueue(lambda r: r['writable'])        # remaining writable data
    enqueue(lambda r: True)                 # everything else readable

    remaining = TOTAL_CAP
    for index in order:
        region = regions[index]
        size = region['end'] - region['base']
        if size > REGION_CAP:
            region['truncated'] = True      # skipped: larger than the region cap
            continue
        if remaining == 0:
            region['truncated'] = True      # skipped: total budget spent
            continue
        want = min(size, remaining)
        data = read_memory(process, region['base'], want)[:remaining]
        region['data'] = data
        remaining -= len(data)
        region['truncated'] = len(data) < size

    rows, total_read, any_truncated = [], 0, False
    for region in regions:
        if not region['readable']:
            continue
        rows.append({
            'start': hx(region['base']),
            'size': region['end'] - region['base'],
            'perm': region['perm'],
            'name': region['name'],
            'read': len(region['data']),
            'data': region['data'].hex(),
            'truncated': region['truncated'],
            'code': 'x' in region['perm'],
        })
        total_read += len(region['data'])
        any_truncated = any_truncated or region['truncated']
    reply = {
        'pc': hx(pc), 'registers': registers, 'regions': rows,
        'truncated': any_truncated, 'totalRead': total_read,
    }
    return reply, regions, stack_pointers


def merge_ranges(ranges):
    merged = []
    for lo, hi in sorted(ranges):
        if merged and lo <= merged[-1][1]:
            merged[-1] = (merged[-1][0], max(merged[-1][1], hi))
        else:
            merged.append((lo, hi))
    return merged


def uncovered_parts(covered, start, end):
    if end <= start:
        return []
    parts, cursor = [], start
    for lo, hi in covered:
        if hi <= cursor:
            continue
        if lo >= end:
            break
        if lo > cursor:
            parts.append((cursor, min(lo, end)))
        cursor = max(cursor, hi)
        if cursor >= end:
            break
    if cursor < end:
        parts.append((cursor, end))
    return parts


def setup_watches(process, regions, ranges, stack_pointers):
    """Pick writable memory to re-read and diff after every single step."""
    candidates = []

    def push(priority, start, end):
        if end > start:
            candidates.append((priority, len(candidates), start, end))

    def page_down(value):
        return value & ~(PAGE - 1)

    def page_up(value):
        return (value + PAGE - 1) & ~(PAGE - 1)

    for region in regions:
        if not (region['readable'] and region['writable']):
            continue
        if 'stack' in region['name'].lower():
            push(0, region['base'], min(region['end'], region['base'] + WATCH_REGION))
            continue
        for sp in stack_pointers:
            if region['base'] <= sp < region['end']:
                start = max(region['base'], page_down(sp - STACK_BELOW))
                end = min(region['end'], page_up(sp + STACK_ABOVE))
                push(0, start, end)
    for region in regions:
        if not (region['readable'] and region['writable']):
            continue
        if any(region['base'] < hi and lo < region['end'] for lo, hi in ranges):
            push(1, region['base'], min(region['end'], region['base'] + WATCH_REGION))
    others = [r for r in regions
              if r['readable'] and r['writable']
              and not any(r['base'] < hi and lo < r['end'] for lo, hi in ranges)
              and not any(r['base'] <= sp < r['end'] for sp in stack_pointers)]
    others.sort(key=lambda r: (r['end'] - r['base'], r['base']))
    for region in others:
        push(2, region['base'], min(region['end'], region['base'] + WATCH_REGION))

    candidates.sort(key=lambda c: (c[0], c[1]))
    # The observer scales its default watch budget with the requested step
    # count: 60 MiB/s over a 4 second budget, clamped to [128 KiB, 8 MiB].
    raw = WATCH_RATE * WATCH_SECONDS / MAX_STEPS
    total = max(128 * 1024, min(WATCH_TOTAL, int(raw) & ~(PAGE - 1)))
    region_cap = min(WATCH_REGION, total)
    watches, covered, remaining = [], [], total
    for _, _, start, end in candidates:
        if remaining == 0:
            break
        end = min(end, start + region_cap)
        for lo, hi in uncovered_parts(covered, start, end):
            if remaining == 0:
                break
            want = min(hi - lo, remaining)
            data = read_memory(process, lo, want)
            if not data:
                continue
            covered = merge_ranges(covered + [(lo, lo + len(data))])
            remaining -= len(data)
            watches.append([lo, data])
    return watches


# Register aliases for AT&T operand addresses: name -> (64-bit register, shift,
# byte count). Partial registers below 32 bits refer to the low bytes of the
# 64-bit register.
_ALIASES = {}
for _full, _names in {
    'rax': ('rax', 'eax', 'ax', 'al', 'ah'),
    'rbx': ('rbx', 'ebx', 'bx', 'bl', 'bh'),
    'rcx': ('rcx', 'ecx', 'cx', 'cl', 'ch'),
    'rdx': ('rdx', 'edx', 'dx', 'dl', 'dh'),
    'rsi': ('rsi', 'esi', 'si', 'sil'),
    'rdi': ('rdi', 'edi', 'di', 'dil'),
    'rbp': ('rbp', 'ebp', 'bp', 'bpl'),
    'rsp': ('rsp', 'esp', 'sp', 'spl'),
    'r8': ('r8', 'r8d', 'r8w', 'r8b'),
    'r9': ('r9', 'r9d', 'r9w', 'r9b'),
    'r10': ('r10', 'r10d', 'r10w', 'r10b'),
    'r11': ('r11', 'r11d', 'r11w', 'r11b'),
    'r12': ('r12', 'r12d', 'r12w', 'r12b'),
    'r13': ('r13', 'r13d', 'r13w', 'r13b'),
    'r14': ('r14', 'r14d', 'r14w', 'r14b'),
    'r15': ('r15', 'r15d', 'r15w', 'r15b'),
}.items():
    for _index, _name in enumerate(_names):
        _ALIASES[_name] = _full


def register_operand(name, values):
    text = name.strip().lstrip('%').lower()
    full = _ALIASES.get(text)
    if full is None or full not in values:
        return None
    value = values[full]
    if text.endswith('b'):
        return value & 0xff
    if text.endswith('w'):
        return value & 0xffff
    if text.endswith('d'):
        return value & 0xffffffff
    if text in ('ah', 'bh', 'ch', 'dh'):
        return (value >> 8) & 0xff
    return value


def parse_atat_memory(operand, values, next_address):
    """Address of an AT&T memory operand, or None for registers/immediates."""
    text = operand.strip()
    if not text or text.startswith('$') or text.startswith('%'):
        return None
    match = re.fullmatch(r'(-?0x[0-9a-f]+|-?[0-9]+)?\(([^)]*)\)', text)
    if match:
        try:
            base = int(match[1], 0) if match[1] else 0
        except ValueError:
            return None
        parts = [p.strip() for p in match[2].split(',')]
        base_name = parts[0] if parts else ''
        index_name = parts[1] if len(parts) > 1 else ''
        scale = int(parts[2], 0) if len(parts) > 2 and parts[2] else 1
        address = base
        if base_name:
            if base_name.lstrip('%').lower() == 'rip':
                address += next_address
            else:
                value = register_operand(base_name, values)
                if value is None:
                    return None
                address += value
        if index_name:
            value = register_operand(index_name, values)
            if value is None:
                return None
            address += value * scale
        return address & ((1 << 64) - 1)
    if re.fullmatch(r'-?(0x[0-9a-f]+|[0-9]+)', text):
        try:
            return int(text, 0) & ((1 << 64) - 1)
        except ValueError:
            return None
    return None


def width_from_mnemonic(mnemonic):
    mnemonic = mnemonic.lower()
    if mnemonic in ('push', 'pushq', 'call', 'callq'):
        return 8
    for suffix, width in (('b', 1), ('w', 2), ('l', 4), ('q', 8)):
        if mnemonic.endswith(suffix):
            return width
    return None


def split_operands(text):
    parts, depth, start = [], 0, 0
    for index, char in enumerate(text):
        if char == '(':
            depth += 1
        elif char == ')':
            depth -= 1
        elif char == ',' and depth == 0:
            parts.append(text[start:index].strip())
            start = index + 1
    tail = text[start:].strip()
    if tail:
        parts.append(tail)
    return parts


def predicted_writes(mnemonic, operands_text, pre_values, from_raw, byte_size):
    """Write ranges an integer instruction performs, from its operands.

    Only memory destinations (last AT&T operand), push and store-immediate
    forms are considered. Reads and address-only `lea` produce none. Width
    comes from the mnemonic suffix; anything unrecognised is left to the
    byte diff.
    """
    mnemonic = mnemonic.lower()
    operands = split_operands(operands_text)
    writes = []
    next_address = from_raw + byte_size
    if mnemonic.startswith('push'):
        rsp = pre_values.get('rsp')
        if rsp is not None:
            writes.append((rsp - 8, 8))
        return writes
    if mnemonic.startswith('call'):
        rsp = pre_values.get('rsp')
        if rsp is not None:
            writes.append((rsp - 8, 8))
        return writes
    if mnemonic.startswith('ret') or mnemonic.startswith('j') or mnemonic.startswith('loop'):
        return writes
    if mnemonic.startswith('cmp') or mnemonic.startswith('test'):
        return writes
    if mnemonic.startswith('lea'):
        return writes
    if mnemonic.startswith('nop'):
        return writes
    if mnemonic.startswith('set') and operands:
        address = parse_atat_memory(operands[-1], pre_values, next_address)
        if address is not None:
            writes.append((address, 1))
        return writes
    if mnemonic.startswith('pop') and operands:
        width = width_from_mnemonic(mnemonic) or 8
        address = parse_atat_memory(operands[-1], pre_values, next_address)
        if address is not None:
            writes.append((address, width))
        return writes
    if not operands:
        return writes
    destination = parse_atat_memory(operands[-1], pre_values, next_address)
    if destination is None:
        return writes
    width = width_from_mnemonic(mnemonic)
    if width is None:
        return writes
    writes.append((destination, width))
    return writes


def diff_watches(process, watches, predicted=()):
    """Re-read watched memory: predicted stores keep their instruction width,
    other changed bytes are reported as <=8 byte writes."""
    changes = []
    for watch in watches:
        address, previous = watch
        now = read_memory(process, address, len(previous))
        if len(now) != len(previous):
            watch[1] = now
            continue
        limit = address + len(previous)
        covered = []
        for write_address, width in predicted:
            if write_address < address or write_address + width > limit:
                continue
            offset = write_address - address
            if previous[offset:offset + width] == now[offset:offset + width]:
                continue
            value = int.from_bytes(now[offset:offset + width], 'little')
            changes.append({
                'op': 'write',
                'address': hx(write_address),
                'size': width,
                'value': hx(value),
            })
            covered.append((write_address, write_address + width))
        index = 0
        while index < len(previous):
            here = address + index
            in_covered = any(lo <= here < hi for lo, hi in covered)
            if previous[index] == now[index] or in_covered:
                index += 1
                continue
            end = index
            while (end < len(previous) and previous[end] != now[end]
                   and not any(lo <= address + end < hi for lo, hi in covered)):
                end += 1
            pos = index
            while pos < end:
                length = min(8, end - pos)
                value = int.from_bytes(now[pos:pos + length], 'little')
                changes.append({
                    'op': 'write',
                    'address': hx(address + pos),
                    'size': length,
                    'value': hx(value),
                })
                pos += length
            index = end
        watch[1] = now
    return changes


def capture(dbg, digest, image, code, entry, start_pc, args, out, label):
    """Launch, break at `start_pc`, snapshot, single-step until return."""
    target = dbg.CreateTarget(str(image))
    check(target.IsValid(), 'LLDB target unavailable')
    error = LLDB.SBError()
    stdout_path = str(out / f'{label}-native-stdout.txt')
    # Match the observer: launch with the initial loader stop, then resolve
    # the instruction breakpoint and continue to it.
    process = target.Launch(LLDB.SBListener(), list(map(str, args)),
                            ['PATH=/usr/bin:/bin'], '/dev/null', stdout_path,
                            '/dev/null', str(out), 0, True, error)
    check(error.Success() and process.IsValid(), f'LLDB launch failed: {error}')
    module = target.GetModuleAtIndex(0)
    check(module.IsValid(), 'LLDB target module unavailable')
    uuid = module.GetUUIDString()
    try:
        resolved = module.ResolveFileAddress(start_pc)
        check(resolved.IsValid() and resolved.GetFileAddress() == start_pc,
              f'breakpoint address {start_pc:#x} not mapped in the target module')
        bp = target.BreakpointCreateBySBAddress(resolved)
        check(bp.IsValid() and bp.GetNumLocations() >= 1, 'unresolved breakpoint')
        continued = process.Continue()
        check(continued.Success() and process.GetState() == LLDB.eStateStopped,
              'continue did not stop at the breakpoint')
        thread = process.GetSelectedThread()
        check(thread.IsValid(), 'no stopped thread')
        frame = thread.GetFrameAtIndex(0)
        pc, inside = locate(frame, uuid)
        check(inside and pc == start_pc, f'stopped at {pc:#x}, expected {start_pc:#x}')
        check(thread.GetStopReason() == LLDB.eStopReasonBreakpoint, 'unexpected stop reason')

        snapshot, regions, stack_pointers = capture_snapshot(
            process, frame, target, module, uuid)
        previous = register_values(frame)
        ranges = module_ranges(target, module)
        watches = setup_watches(process, regions, ranges, stack_pointers)
        rows, stop_reason = [], 'limit'
        for _ in range(MAX_STEPS):
            frame = thread.GetFrameAtIndex(0)
            check(frame.IsValid(), 'no frame while stepping')
            from_pc, from_inside = locate(frame, uuid)
            check(from_inside and from_pc in code,
                  f'PC {from_pc:#x} is not a decoded instruction of the function')
            ins = code[from_pc]
            load = frame.GetPCAddress().GetLoadAddress(target)
            raw = read_memory(process, load, ins['size'])
            check(raw.hex() == ins['bytes'],
                  f'live instruction differs from file bytes at {from_pc:#x}')
            listing = target.ReadInstructions(frame.GetPCAddress(), 1)
            live = listing.GetInstructionAtIndex(0) if listing.GetSize() > 0 else None
            check(live is not None and live.IsValid() and live.GetByteSize() == ins['size'],
                  f'cannot disassemble the instruction at {from_pc:#x}')
            predicted = predicted_writes(live.GetMnemonic(target), live.GetOperands(target),
                                         previous, load, ins['size'])
            error = LLDB.SBError()
            thread.StepInstruction(False, error)
            check(error.Success() and process.GetState() == LLDB.eStateStopped,
                  f'single step failed at {from_pc:#x}: {error}')
            after_frame = thread.GetFrameAtIndex(0)
            check(after_frame.IsValid(), 'no frame after single step')
            to_pc, _ = locate(after_frame, uuid)
            after_values = register_values(after_frame)
            changes = diff_watches(process, watches, predicted)
            previous = after_values
            rows.append({
                'pc': hx(from_pc),
                'next': hx(to_pc),
                'registers': register_json(after_values),
                'changes': changes,
            })
            if to_pc not in code:
                stop_reason = 'returned' if ins['flow'] == 'return' else 'external'
                break
        check(rows and stop_reason == 'returned',
              f'{label}: recording stopped on {stop_reason} after {len(rows)} steps')
        record = dict(snapshot)
        record.update({
            'state': 'recorded',
            'binaryId': digest,
            'entry': hx(entry),
            'pc': hx(start_pc),
            'steps': rows,
            'stopReason': stop_reason,
            'label': label,
        })
        return record
    finally:
        if process.IsValid() and process.GetState() not in (
                LLDB.eStateExited, LLDB.eStateDetached, LLDB.eStateInvalid):
            process.Kill()
        dbg.DeleteTarget(target)


# ---------------------------------------------------------------------------
# Provider protocol v2 snapshot replay.


def send_provider(provider, request, timeout=120):
    raw = json.dumps(request, separators=(',', ':')).encode() + b'\n'
    provider.stdin.write(raw)
    provider.stdin.flush()
    readable, _, _ = select.select([provider.stdout], [], [], timeout)
    check(readable, 'provider reply timeout')
    line = provider.stdout.readline()
    check(line.endswith(b'\n'), 'missing or oversized provider response')
    check(len(line) <= 64 * 1024 * 1024, 'provider response exceeds protocol limit')
    return json.loads(line)


def snapshot_request(digest, entry, code, record):
    """Build protocol v2 Run the way `Snapshot::from_record` does."""
    registers = {name: hx(number(value)) for name, value in record['registers'].items()}
    pc = number(record['pc'])
    rip = number(registers.get('rip'))
    slide = (rip - pc
             if rip is not None and rip > pc and (rip - pc) % PAGE == 0 else 0)
    regions = []
    for region in record['regions']:
        regions.append({
            'start': number(region['start']),
            'size': region['size'],
            'perm': region['perm'],
            'name': region.get('name', ''),
            'data': region['data'],
            'truncated': bool(region.get('truncated')),
        })
    return {
        'version': 2,
        'binary_id': digest,
        'entry': entry,
        'code': [[address, ins['bytes']] for address, ins in sorted(code.items())],
        'args': [0, 0, 0, 0, 0, 0],
        'buffer': None,
        'steps': len(record['steps']),
        'snapshot': {
            'pc': pc,
            'registers': registers,
            'regions': regions,
            'slide': slide,
        },
    }


def reg_map(mapping):
    out = {}
    for name, value in mapping.items():
        if name == 'rip':
            continue
        value = number(value)
        check(value is not None, 'invalid register value')
        out[name] = value & FLAG_MASK if name == 'rflags' else value
    return out


def compare_record(record, trace):
    """Compare one record with its replay and return the first divergence.

    Same rules as the Studio host: a step matches when its PC agrees, the
    register changes against the previous recorded step equal the replay's,
    and every recorded memory write is performed. Returns ``None`` when all
    steps and the stop reason agree, otherwise the zero-based mismatch index.
    """
    expected, actual = record['steps'], trace['steps']
    previous = reg_map(record['registers'])
    matched = 0
    for index in range(max(len(expected), len(actual))):
        same = index < len(expected) and index < len(actual)
        want, got = (expected[index], actual[index]) if same else (None, None)
        if same:
            same = number(got['pc']) == number(want['pc'])
        if same:
            after = reg_map(want['registers'])
            recorded_changes = {name: value for name, value in after.items()
                                if previous.get(name) != value}
            replay_changes = reg_map(got['changes'])
            same = (len(recorded_changes) == len(replay_changes)
                    and all(replay_changes.get(name) == value
                            for name, value in recorded_changes.items()))
        if same:
            same = all(
                any(m['op'] == 'write'
                    and number(m['address']) == number(change['address'])
                    and m['size'] == change['size']
                    and number(m['value']) == number(change['value'])
                    for m in got['memory'])
                for change in want['changes'] if change.get('op') == 'write')
        if same and matched == index:
            matched += 1
            previous = reg_map(want['registers'])
    agreed = (matched == len(expected) == len(actual)
              and trace['stop'] == 'returned' and record['stopReason'] == 'returned')
    return None if agreed else matched


def provider_trace(provider, record, digest, entry, code):
    """Replay one record and return the emulator's trace after shape checks."""
    request = snapshot_request(digest, entry, code, record)
    reply = send_provider(provider, request)
    check(reply.get('version') == 2 and reply.get('binary_id') == digest
          and number(reply.get('entry')) == entry, 'wrong reply identity or version')
    result = reply.get('result')
    check(isinstance(result, dict) and 'Ok' in result, f'provider rejected record: {result}')
    trace = result['Ok']
    outcome = trace.get('snapshot')
    check(outcome is not None, 'replay did not report a snapshot outcome')
    check(not outcome.get('code_mismatch'), f'recorded code bytes differ: {outcome["code_mismatch"]}')
    conflicts = [r for r in outcome.get('regions', []) if r['status'] == 'conflict']
    check(not conflicts, f'replay region conflict: {conflicts}')
    return trace


def verify_replay(provider, record, digest, entry, code):
    trace = provider_trace(provider, record, digest, entry, code)
    mismatch = compare_record(record, trace)
    check(mismatch is None, f'replay diverged at step {mismatch} of {record["pc"]}')
    return trace


def replay(provider, record, digest, entry, code):
    trace = verify_replay(provider, record, digest, entry, code)
    outcome = trace['snapshot']
    return {
        'stop': trace['stop'],
        'steps': len(trace['steps']),
        'final': trace['final'],
        'regions_mapped': sum(1 for r in outcome['regions'] if r['status'] == 'mapped'),
        'regions_truncated': sum(1 for r in outcome['regions'] if r['status'] == 'partial'),
        'diffs': len(outcome.get('diffs', [])),
        'gaps': len(outcome.get('gaps', [])),
    }, trace


def negative_controls(provider, record, digest, entry, code):
    """A corrupted register observation must be caught at that step, and a
    changed program byte must not replay silently."""
    k = len(record['steps']) // 2
    altered = json.loads(json.dumps(record))
    step = altered['steps'][k]
    before = reg_map(record['registers']) if k == 0 else reg_map(record['steps'][k - 1]['registers'])
    current = number(step['registers']['rax'])
    wrong = current ^ 0x5a5a
    if wrong == before.get('rax'):
        wrong ^= 0x11
    step['registers']['rax'] = hx(wrong)
    trace = provider_trace(provider, altered, digest, entry, code)
    mismatch = compare_record(altered, trace)
    check(mismatch == k, f'corrupted register at step {k} reported at {mismatch}')

    changed = dict(code)
    inside = sorted(changed, key=lambda pc: pc)[len(code) // 2]
    ins = dict(changed[inside])
    raw = bytearray.fromhex(ins['bytes'])
    raw[-1] ^= 0x01
    ins['bytes'] = raw.hex()
    changed[inside] = ins
    # A region holding this instruction usually differs from the new "file".
    try:
        verify_replay(provider, record, digest, entry, changed)
        detected = False
    except ValueError as error:
        message = str(error)
        detected = ('code' in message or '指令' in message or 'diverg' in message
                    or 'boundary' in message or '边界' in message or 'decodes' in message
                    or 'rejected' in message or 'mapped' in message)
    check(detected, 'changed program byte was not reported')


# ---------------------------------------------------------------------------
# Driver


def native(image, args):
    return json.loads(run(str(image), *map(str, args)).splitlines()[-1])


def record_variant(args, root, name, dbg, provider, capture_budget):
    image = root / 'build' / name
    out = root / name
    out.mkdir()
    digest, symbols, code = load_graph(args.engine, image, out)
    entry = symbols['_evaluate_features']
    args_list = [str(v) for v in RECORD_INPUT]
    result = EXPECTED[RECORD_INPUT]

    # The debugger is not involved in the behavior check: both builds and an
    # independent table must agree on every matrix row.
    for case in CASES:
        expected = EXPECTED[case]
        for variant in ('plain', 'flow'):
            got = native(root / 'build' / variant, case)
            check(got == {'result': expected, 'decision': expected},
                  f'{variant} native output differs for {case}: {got}')
    summary = {
        'binary_id': digest,
        'entry': hx(entry),
        'native_result': hx(result),
        'batch': native(root / 'build' / name, ['--batch']),
        'captures': [],
    }
    records = []
    if capture_budget >= 1:
        records.append(('entry', capture(dbg, digest, image, code, entry, entry,
                                         args_list, out, 'entry')))
    if capture_budget >= 2:
        path = [number(step['pc']) for step in records[0][1]['steps']]
        check(len(path) >= 4, 'observed path too short for an interior breakpoint')
        # The flattened build visits its dispatcher several times, so pick
        # the middle instruction of the path that was visited exactly once;
        # the breakpoint then hits that occurrence unambiguously.
        unique = [i for i, address in enumerate(path) if path.count(address) == 1]
        check(unique, 'observed path has no uniquely visited instruction')
        half = unique[len(unique) // 2]
        interior = path[half]
        check(interior != entry, 'interior breakpoint equals the entry')
        inner = capture(dbg, digest, image, code, entry, interior, args_list, out, 'interior')
        check([number(s['pc']) for s in inner['steps']] == path[half:],
              'interior recording is not the observed suffix from that instruction')
        records.append(('interior', inner))

    if provider is not None and records:
        negative_controls(provider, records[0][1], digest, entry, code)
    for label, record in records:
        check(number(record['registers']['rax']) is not None, 'missing return register')
        check(number(record['steps'][-1]['registers']['rax']) == result,
              f'{name} {label}: recorded return differs from native result')
        check(any(change['op'] == 'write' for step in record['steps']
                  for change in step['changes']), f'{name} {label}: no memory write recorded')
        dump(out / (label + '.json'), record)
        capture_summary = {'label': label, 'steps': len(record['steps']),
                           'writes': sum(len(s['changes']) for s in record['steps']),
                           'regions': len(record['regions']),
                           'truncated': record['truncated'],
                           'bytes': record['totalRead']}
        if provider is not None:
            replayed, trace = replay(provider, record, digest, entry, code)
            check(number(trace['final']['rax']) == result,
                  f'{name} {label}: replayed return differs from native result')
            capture_summary['replay'] = replayed
        summary['captures'].append(capture_summary)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--engine', type=Path, required=True)
    parser.add_argument('--provider', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--lldb-cases', type=int, default=4, choices=range(5),
                        help='0: no debugger; 1: plain entry; 2: + plain interior; '
                             '3: + flow entry; 4: + flow interior')
    args = parser.parse_args()
    check(platform.system() == 'Darwin' and platform.machine() == 'x86_64',
          'native Intel macOS required')
    args.engine = args.engine.resolve(strict=True)
    args.provider = args.provider.resolve(strict=True)
    os.umask(0o077)
    root = args.output.resolve()
    root.mkdir(mode=0o700)
    build = root / 'build'
    build.mkdir()
    subprocess.run(['/bin/bash', HERE / 'build.sh', build], check=True, timeout=180)

    dbg = provider = None
    try:
        if args.lldb_cases:
            dbg = make_lldb()
            provider = subprocess.Popen([str(args.provider)], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                        cwd=root)
        result = {}
        for index, variant in enumerate(('plain', 'flow')):
            budget = max(0, min(2, args.lldb_cases - 2 * index))
            result[variant] = record_variant(args, root, variant, dbg, provider, budget)
        check(result['plain']['batch'] == result['flow']['batch'], 'mixed batch differs')
        check(result['plain']['binary_id'] != result['flow']['binary_id'], 'identical builds')
        dump(root / 'summary.json', result)
        for variant, entry in result.items():
            print(variant, json.dumps(entry, ensure_ascii=False), flush=True)
    finally:
        if provider is not None:
            provider.stdin.close()
            provider.wait(timeout=5)
        if dbg is not None:
            LLDB.SBDebugger.Destroy(dbg)


if __name__ == '__main__':
    main()
