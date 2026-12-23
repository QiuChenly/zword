#!/usr/bin/env python3
"""Compare Zword Qt metadata against moc JSON and original symbol addresses."""
import argparse
import json
from pathlib import Path
import platform
import random
import re
import struct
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


# The four behavior columns in Behavior.cpp, in order. The reference keys
# include moc argument types to distinguish the two Inspector::select slots.
TARGETS = {
    ('Inspector', 'scale', 'int,int'): '__ZN7Gallery9Inspector5scaleEii',
    ('Panel', 'bounded', 'int'): '__ZNK7Gallery5Panel7boundedEi',
    ('Panel', 'setLevel', 'int'): '__ZN7Gallery5Panel8setLevelEi',
    ('Inspector', 'select', 'int'): '__ZN7Gallery9Inspector6selectEi',
}
FORWARDED = {
    **TARGETS,
    ('Panel', 'toggle', 'Mode'): '__ZN7Gallery5Panel6toggleENS0_4ModeE',
    ('Panel', 'setTitle', 'QString'): '__ZN7Gallery5Panel8setTitleERK7QString',
    ('Inspector', 'select', 'QString'): '__ZN7Gallery9Inspector6selectERK7QString',
}
NAMED = {
    **TARGETS,
    ('Panel', 'levelChanged', 'int'): '__ZN7Gallery5Panel12levelChangedEi',
    ('Inspector', 'activeChanged', 'bool'): '__ZN7Gallery9Inspector13activeChangedEb',
}


def method_key(cls, method):
    return (cls['name'].split('::')[-1], method['name'], ','.join(a['ty'] for a in method['arguments']))


def decompile_methods(zword, store, image, symbol_table, targets):
    """Query independently at nm entries, using the same paging and entry options as qt-project."""
    bodies = {}
    for key, symbol in targets.items():
        pc = hex(symbol_table[symbol])
        answer = json.loads(subprocess.check_output([
            zword, 'decompile', '--store', store, '--budget-ms', '180000', '--assume-entry',
            '--max-bytes', '65536', image, pc]))
        if answer.get('address') != pc or answer.get('complete_text') is not True or not answer.get('pseudocode'):
            raise ValueError(f'incomplete decompilation at {symbol} ({pc})')
        bodies[key] = answer
    assert len({body['address'] for body in bodies.values()}) == len(targets)
    return bodies


def compare(project, expected, symbol_table, bodies, *, stripped):
    recovered = json.loads((project / 'index.json').read_text())
    paths, direct = set(), set()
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
            invoke = method['invoke']
            assert int(invoke['case_pc'], 16) != got['dispatcher']
            assert {'invoke_meta_method', 'case_branch', 'function_starts'} <= set(invoke['evidence'])
            assert method['body_path'] in readme and method['body_path'] in header
            path = (project / method['body_path']).resolve()
            if not path.is_relative_to(project / 'Implementations'):
                raise ValueError('unexpected method path')
            paths.add(path)
            code = path.read_text()
            key = method_key(got, method)
            if key in bodies:
                direct.add(key)
                body = bodies[key]
                assert body['binary_id'] == recovered['binary_id']
                assert method['code_kind'] == 'method' and method['target'] == body['address'], key
                assert method['target_basis'] == ('moc_forwarder' if stripped else 'symbol'), key
                assert method['target'] != hex(got['dispatcher'])
                if stripped:
                    assert kind != 'signal' and method['target'] == invoke['call_target']
                assert method['complete_text'] is True
                assert method['body_status'] == ('complete' if body['analysis_status'] == 'complete' else 'partial')
                assert code.endswith('\n' + body['pseudocode']), key
                assert all(line.startswith('//') for line in code.removesuffix(body['pseudocode']).splitlines())
            else:
                assert method['code_kind'] == 'dispatcher' and int(method['target'], 16) == got['dispatcher'], key
                assert method['target_basis'] == 'dispatcher' and 'forwarding' not in method
                assert f'Shared {name}::qt_static_metacall' in code
                assert f'[{i}] {kind} ' in code and method['name'] in code
            assert any(line and not line.startswith('//') for line in code.splitlines())
            method_count += 1
    assert (method_count, property_count, enum_count) == (10, 3, 1)
    assert direct == bodies.keys() and len(direct) == (7 if stripped else 6)
    assert recovered['bodies'] == len(paths) == len(direct) + 2
    if stripped:
        print('moc records verified: 2 classes, 10 methods, 3 properties, 1 enum')
    print(project.name, 'nm entries verified: 2 staticMetaObjects, 2 shared dispatchers,', len(direct), 'methods')
    return recovered['declarations']


def arm_starts(asm, count):
    """Trace the fixture's textual otool comparisons to the exact local-ID leaves."""
    instructions = dict(asm)
    invoke, = [pc + 4 if op.startswith('cbnz') else int(op.split()[-1], 16)
               for pc, op in asm if re.fullmatch(r'cbn?z w1, 0x[0-9a-f]+', op)]

    def leaf(local):
        pc = invoke
        for _ in range(len(asm)):
            op = instructions[pc]
            if op.startswith('cbz w2, '):
                if local == 0:
                    return int(op.split()[-1], 16)
                pc += 4
                continue
            assert op.startswith('cmp w2, #'), (local, hex(pc), op)
            value = int(op.split('#')[1], 0)
            branch, dest = instructions[pc + 4].split()
            assert branch in ('b.gt', 'b.eq', 'b.ne')
            if branch != 'b.gt' and local == value:
                return int(dest, 16) if branch == 'b.eq' else pc + 8
            pc = int(dest, 16) if branch == 'b.ne' or (branch == 'b.gt' and local > value) else pc + 8
        raise AssertionError(f'no leaf for local ID {local}')

    return [leaf(i) for i in range(count)]


def forwarding_reference(arch, instructions, successor, case, site, method):
    """Locate the final argument loads and guarded result store in the fixture's otool listing."""
    pc = case

    def take(op):
        nonlocal pc
        assert instructions[pc] == op, (hex(pc), instructions[pc], op)
        here, pc = pc, successor[pc]
        return hex(here)

    arm = arch == 'arm64'
    types = [a['ty'] for a in method['arguments']]
    if types == ['QString']:
        loads = [take('ldr x1, [x3, #0x8]' if arm else 'movq 0x8(%rcx), %rsi')]
        transfer = 'indirect'
    else:
        assert types in (['int'], ['Mode'], ['int', 'int'])
        if arm:
            take('ldp x8, x9, [x3, #0x8]' if len(types) == 2 else 'ldr x8, [x3, #0x8]')
            loads = [take('ldr w1, [x8]')]
            if len(types) == 2:
                loads.append(take('ldr w2, [x9]'))
        else:
            take('movq 0x8(%rcx), %rax')
            if len(types) == 2:
                take('movq 0x10(%rcx), %rdx')
            loads = [take('movl (%rax), %esi')]
            if len(types) == 2:
                loads.append(take('movl (%rdx), %edx'))
        transfer = 'value32'
    proof = {'arguments': [{'slot': i, 'transfer': transfer, 'instruction': load}
                           for i, load in enumerate(loads, 1)]}
    if method['result'] == 'int':
        take('mov x19, x3' if arm else 'movq %rcx, %rbx')
        assert pc == site
        pc = successor[site]
        take('ldr x8, [x19]' if arm else 'movq (%rbx), %rcx')
        if not arm:
            take('testq %rcx, %rcx')
        skip = instructions[pc].split()[-1]
        take(('cbz x8, ' if arm else 'je ') + skip)
        proof['result_store'] = take('str w0, [x8]' if arm else 'movl %eax, (%rcx)')
        assert pc == int(skip, 16) or instructions[pc] == ('b ' if arm else 'jmp ') + skip
    else:
        assert method['result'] == 'void'
    return proof


def dispatch_reference(image, declarations, symbol_table, arch):
    """Read the fixture dispatchers with otool. Check transfers against nm or the import stub."""
    def otool(*args):
        return subprocess.check_output(['xcrun', 'otool', *args, image], text=True).splitlines()

    if arch == 'x86_64':
        text = [line.split(None, 1) for line in otool('-s', '__TEXT', '__text')
                if re.match(r'^[a-f0-9]{16}\s', line)]
        base = int(text[0][0], 16)
        code = bytes.fromhex(' '.join(data for _, data in text))
    listing = [(int(p[0], 16), ' '.join(p[1:])) for line in otool('-tv')
               if len(p := line.partition(';')[0].split()) >= 2 and re.fullmatch(r'[a-f0-9]{16}', p[0])]
    stubs = '\n'.join(otool('-Iv')).split('(__TEXT,__stubs)', 1)[1].split('Indirect symbols', 1)[0]
    activate, = [int(line.split()[0], 16) for line in stubs.splitlines() if 'QMetaObject8activate' in line]
    failure, = [int(line.split()[0], 16) for line in stubs.splitlines() if line.rstrip().endswith('___stack_chk_fail')]
    result = {}
    for cls in declarations:
        start = cls['dispatcher']
        limit = min(addr for addr in symbol_table.values() if addr > start)
        asm = [(pc, op) for pc, op in listing if start <= pc < limit]
        instructions = dict(asm)
        count = len(cls['methods'])
        if arch == 'x86_64':
            # The local ID is in %edx. The outer Call switch uses %esi.
            guard, = [i for i, (_, op) in enumerate(asm)
                      if op == f'cmpl ${count - 1:#x}, %edx' and asm[i + 1][1].startswith('ja ')]
            lea, = [i for i in range(guard + 1, guard + 5) if asm[i][1].startswith('leaq ')]
            displacement = int(asm[lea][1].split()[1].split('(')[0], 0)
            table = asm[lea + 1][0] + displacement
            assert base <= start < table and table + 4 * count <= limit
            starts = [table + delta for delta in struct.unpack_from(f'<{count}i', code, table - base)]
            limit = table
        else:
            starts = arm_starts(asm, count)
        assert len(set(starts)) == count and all(start < pc < limit and pc in instructions for pc in starts)
        successor = {pc: next_pc for (pc, _), (next_pc, _) in zip(asm, asm[1:])}
        for m, case in zip(cls['methods'], starts):
            key = method_key(cls, m)
            target = activate if m['kind'] == 'signal' else symbol_table[FORWARDED[key]]
            kind = 'tail_jump' if m['kind'] == 'slot' else 'direct_call'
            site = case
            seen = set()
            while True:
                assert site < limit and site not in seen and (site == case or site not in starts), key
                seen.add(site)
                op = instructions[site]
                mnemonic = op.split()[0]
                if mnemonic in ('jne', 'b.ne'):
                    # Stack guard failure leaves the normal path.
                    fail = instructions[int(op.split()[1], 16)]
                    assert fail in (f'bl {failure:#x}', f'callq {failure:#x}')
                elif mnemonic in ('b', 'bl', 'jmp', 'jmpq', 'callq'):
                    dest = int(op.split()[1], 16)
                    if mnemonic == 'b' and dest in instructions:
                        site = dest  # A slot may join a property setter's epilogue.
                        continue
                    assert dest == target, (key, op, hex(target))
                    assert (mnemonic in ('jmp', 'jmpq', 'b')) == (kind == 'tail_jump')
                    break
                else:
                    assert not mnemonic.startswith(('b.', 'cb', 'tb', 'br', 'blr', 'j', 'ret', 'call')), (key, op)
                site = successor[site]
            proof = None if m['kind'] == 'signal' else forwarding_reference(arch, instructions, successor, case, site, m)
            result[cls['name'], m['local_index']] = (hex(case), hex(site), hex(target), kind, proof)
    assert len(result) == 10
    return result


def check_dispatch(project, reference, arch):
    data = json.loads((project / 'index.json').read_text())
    assert data['architecture'] == arch
    required = 'relative_jump_table' if arch == 'x86_64' else 'selector_comparison'
    checked = set()
    for cls in data['declarations']:
        header = (project / cls['path']).read_text()
        for m in cls['methods']:
            i = m['local_index']
            case, site, target, kind, proof = reference[cls['name'], i]
            if m.get('target_basis') == 'moc_forwarder':
                assert proof and m['forwarding'] == proof, (method_key(cls, m), m.get('forwarding'), proof)
            else:
                assert 'forwarding' not in m
            invoke = m['invoke']
            assert (cls['name'], i) not in checked
            checked.add((cls['name'], i))
            assert {required, 'direct_call_target'} <= set(invoke['evidence'])
            assert (invoke['case_pc'], invoke['call_pc'], invoke['call_target'], invoke['relation']) == (case, site, target, kind)
            note = f'invoke branch {case} · {kind} {site} -> {target}'
            line, = [line for line in header.splitlines() if f'// {m["kind"]} [{i}]' in line]
            assert note in line and m['body_path'] in line
            body = (project / m['body_path']).read_text()
            if m['code_kind'] == 'dispatcher':
                assert any(line.startswith(f'// [{i}] ') and note in line for line in body.splitlines())
            elif m['target_basis'] == 'moc_forwarder':
                assert f'inferred moc target {target}' in line
                assert f'local ID {i} · {note}' in body and '// Symbol match' not in body
            else:
                assert '// Symbol match for ' in body
    assert checked == reference.keys()


def bind_stripped(text, arch, key, symbol_table):
    """Bind only nm-verified function names and two known signal transports.

    No generated pointer packing or Qt calls are compiled. Keep the actual
    scalar expressions, receiver store, guard and event payload for checked_code.
    """
    owner, name, _ = key
    pc = symbol_table[TARGETS[key]]
    lines = [line.strip() for line in text.splitlines() if not line.startswith('//')]
    if len(lines) < 3 or len(text) > 4096 or lines[-1] != '}':
        raise ValueError(f'unexpected stripped body for {name}')
    if name in ('setLevel', 'select'):
        level = name == 'setLevel'
        signal, arg = ('levelChanged', 'int') if level else ('activeChanged', 'bool')
        callee = f'Gallery::{owner}::{signal}'
        if arch == 'x86_64':
            target = symbol_table[NAMED[owner, signal, arg]]
            prefix = f'return sub_{target:x}('
            if not lines[-2].startswith(prefix):
                raise ValueError(f'unexpected signal target in {name}')
            lines[-2] = f'return {callee}(' + lines[-2][len(prefix):]
        else:
            # The stripped arm64 decompilation folds the signal into the slot.
            # Require its complete argv layout, owner and local signal ID (zero
            # for both classes) before reducing it to a host event recorder.
            meta = symbol_table[f'__ZN7Gallery{len(owner)}{owner}16staticMetaObjectE']
            packet = f'struct s_{pc:x}_1'
            ty, local = ('uint32_t', 'local_2c') if level else ('uint8_t', 'local_29')
            payload = re.fullmatch(rf'{local} = (v[0-9]+);', lines[-5]) if len(lines) >= 15 else None
            if (not payload or lines[:6] != [packet + ' {', 'uint64_t field_0;', 'uint64_t field_8;',
                                            'uint64_t field_10;', 'uint8_t pad_18[0x10];', '};']
                    or lines[7:9] != [f'{ty} {local};', packet + ' local_28;']
                    or lines[-4:-1] != ['local_28.field_0 = 0;', f'local_28.field_8 = (uint64_t)&{local};',
                                        f'return QMetaObject::activate(x0, &g_{meta:x}, 0, &local_28) /* arguments inferred */;']
                    or not lines[6].startswith('uint64_t ')):
                raise ValueError(f'unexpected signal packet in {name}')
            # Both slots are void in moc. The inferred activate return is unused.
            lines = ['void ' + lines[6][len('uint64_t '):], *lines[9:-5],
                     f'{callee}(x0, ({ty}){payload[1]}); return;', '}']
    entry = f' sub_{pc:x}('
    if entry not in lines[0]:
        raise ValueError(f'unexpected stripped entry for {name}')
    lines[0] = lines[0].replace(entry, f' Gallery::{owner}::{name}(', 1)
    return '\n'.join(lines)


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
        payload = 'uint32_t' if name == 'setLevel' else 'uint(?:8|32)_t'
        target = rf'Gallery::{owner}::{signal}\({this}, (?:\({payload}\))?v[0-9]+\);'
        void = declaration.startswith('void ')
        if not re.fullmatch(target + ' return;' if void else 'return ' + target, call):
            raise ValueError(f'unexpected signal call in {name}')
        store = re.fullmatch(rf'{this}\[(0x[0-9a-f]+|[0-9]+)\] = v[0-9]+;', body.pop() if body else '')
        if not store or int(store[1], 0) >= 4096:
            raise ValueError(f'unexpected store in {name}')
        prefix += f'constexpr size_t {index} = {store[1]};\n'
        if name == 'setLevel':
            guard = rf'if \(v[0-9]+ == {this}\[{store[1]}\]\) return' + (';' if void else r' v[0-9]+;')
            if not body or not re.fullmatch(guard, body.pop()):
                raise ValueError('unexpected setLevel guard')
    # Binary operators must have scalar operands on both sides. No arbitrary
    # calls, additional statements, pointer casts or indirect accesses.
    scalar = rf'(?:\((?:u?int32_t\)|uint64_t\))?)*(?:0x[0-9a-f]+|[0-9]+|v[0-9]+|{a}|{b})\)*'
    expression = rf'{scalar}(?: (?:>=|>>|[<>?:*&^+|-]) {scalar})*;'
    for i, line in enumerate(body):
        start = 'return ' if not slot and i == len(body) - 1 else rf'uint(?:8|32)_t v{i + 1} = '
        rhs = line.partition(' = ')[2] or line
        if (not re.fullmatch(start + expression, line)
                or any(not 1 <= int(v) <= i for v in re.findall(r'v([0-9]+)', rhs))
                or re.search(r'>> (?!(?:31|0x1f)\b)', rhs)):
            raise ValueError(f'unexpected expression in {name}')
    return prefix + code + '\n'


def run_behavior(bodies, symbol_table, sdk, arch, out, data, *, stripped):
    work = out
    if stripped:
        work = out / 'StrippedHost'
        work.mkdir(mode=0o700)
    fragments, details = [], {}
    for key, symbol in TARGETS.items():
        owner, name, args = key
        body = bodies[key]
        if body['address'] != hex(symbol_table[symbol]) or body['complete_text'] is not True:
            raise ValueError(f'expected independent method body for {symbol}')
        text = body['pseudocode']
        if stripped:
            text = bind_stripped(text, arch, key, symbol_table)
        fragments.append(checked_code(text, arch, owner, name))
        details[f'{owner}::{name}({args})'] = {'target': body['address'], 'body_status': body['analysis_status']}
    with (work / 'checked.inc').open('x') as checked:
        checked.write(''.join(fragments))
    source = Path(__file__).resolve().parent
    framework = str(sdk / 'lib')
    program = work / 'BehaviorCheck'
    subprocess.run(['xcrun', 'clang++', '-std=c++17', '-O2', '-I', work, '-I', source, '-F' + framework,
                    '-framework', 'QtCore', '-Xlinker', '-rpath', '-Xlinker', framework,
                    source / 'Panel.cpp', out / 'moc_Panel.cpp', source / 'Behavior.cpp', '-o', program], check=True)
    result = subprocess.check_output([program], input=data, text=True, timeout=30)
    return details, [list(map(int, line.split())) for line in result.splitlines()]


def summarize(details, rows, total):
    counts = []
    for i, info in enumerate(details.values()):
        failures = [n for n, row in enumerate(rows) if row[i] != 1]
        counts.append(len(rows) - len(failures))
        info['vectors'] = [counts[-1], len(rows)]
        if failures:
            info['first_mismatch_tsv_line'] = failures[0] + 2
    return {'methods_compared': [len(details), total], 'methods_matching': [counts.count(len(rows)), total],
            'vectors': [sum(counts), len(rows) * len(details)]}


def check_behavior(named, stripped, symbol_table, sdk, arch, out, declarations):
    methods = [m for c in declarations for m in c['methods']]
    total = len(methods)
    named_count = sum(m['code_kind'] == 'method' for m in methods)
    assert total == 10 and named_count == len(named) == 6 and stripped.keys() == FORWARDED.keys()
    edge = [-(2**31), -101, -1, 0, 1, 2, 4, 5, 6, 99, 100, 101, 2**31 - 1]
    rng = random.Random(2026)
    cases = [(a, b) for a in edge for b in edge]
    cases += [(rng.randrange(-200, 201), rng.randrange(-10, 11)) for _ in range(4096)]
    data = ''.join(f'{a} {b}\n' for a, b in cases)
    details, rows = run_behavior(named, symbol_table, sdk, arch, out, data, stripped=False)
    stripped_details, stripped_rows = run_behavior(stripped, symbol_table, sdk, arch, out, data, stripped=True)
    columns = ['scale', 'bounded', 'level', 'level_count', 'level_value', 'level_at_emit',
               'active', 'active_count', 'active_value', 'active_at_emit']
    for batch in (rows, stripped_rows):
        if len(batch) != len(cases) or any(len(row) != len(columns) + len(TARGETS) for row in batch):
            raise ValueError('incomplete host comparison')
    with (out / 'native.tsv').open('x') as reference:
        print('a', 'b', *columns, sep='\t', file=reference)
        for (a, b), row, other in zip(cases, rows, stripped_rows):
            values = row[len(TARGETS):]
            if values != other[len(TARGETS):]:
                raise ValueError('host reference differs between runs')
            print(a, b, *values, sep='\t', file=reference)
            if values[0] != max(0, min(a, 100)) * max(1, min(b, 5)):
                raise ValueError('native scale differs from the Python reference')
    behavior = summarize(details, rows, total)
    stripped_behavior = summarize(stripped_details, stripped_rows, total)
    scale = details['Inspector::scale(int,int)']['vectors']
    score = {'architecture': arch, 'host': platform.machine(), 'native_reference': 'native.tsv',
             'named_methods': [named_count, total], 'baseline': {'methods': [1, total], 'vectors': scale},
             'host_behavior': behavior, 'methods': details,
             'stripped_host_behavior': stripped_behavior, 'stripped_method_details': stripped_details}
    with (out / 'behavior.json').open('x') as report:
        report.write(json.dumps(score, indent=2) + '\n')
    print('scale behavior on the host:', scale[0], 'matches, 1 of 10 reflected methods tested')
    print(arch, 'host behavior', behavior)
    print(arch, 'stripped host behavior', stripped_behavior)
    if any(b['methods_matching'] != b['methods_compared'] for b in (behavior, stripped_behavior)):
        raise ValueError(f'host behavior differs, see {out / "behavior.json"}')


def check_focus(project, focused, argument):
    full = json.loads((project / 'index.json').read_text())
    data = json.loads((focused / 'index.json').read_text())
    assert data['binary_id'] == full['binary_id'] and data['architecture'] == full['architecture']
    assert data['classes'] == 1 and data['bodies'] == 1
    cls, = data['declarations']
    method, = [m for m in cls['methods'] if 'body_path' in m]
    key = ('Inspector', 'select', argument)
    assert method_key(cls, method) == key
    expected, = [m for c in full['declarations'] if c['name'] == cls['name']
                 for m in c['methods'] if method_key(c, m) == key]
    assert method == expected, (key, method, expected)
    assert (focused / method['body_path']).read_bytes() == (project / expected['body_path']).read_bytes()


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
    zword = args.zword.resolve()
    cmd = [zword, 'qt-project', '--store', out / 'store', '--budget-ms', '180000']

    def analyze(binary, folder, *options):
        destination = out / folder
        subprocess.run([*cmd, binary, '--output', destination, *options], stdout=subprocess.DEVNULL, check=True)
        return destination

    def focus(binary, project, prefix):
        for arg, suffix in [('int', ''), ('QString', 'QString')]:
            focused = analyze(binary, prefix + suffix, '--filter', 'Inspector', '--method', f'select({arg})')
            check_focus(project, focused, arg)

    # Use the stripped library before opening the independent symbol-bearing
    # build. The fixtures have separate image IDs and no symbol sidecars.
    full = analyze(image, 'Recovered')
    stripped_bodies = decompile_methods(zword, out / 'direct-store', image, symbol_table, FORWARDED)
    classes = compare(full, reference, symbol_table, stripped_bodies, stripped=True)
    branches = dispatch_reference(image, classes, symbol_table, args.arch)
    check_dispatch(full, branches, args.arch)
    repeat = analyze(image, 'Repeat')
    files = lambda d: {p.relative_to(d): p.read_bytes() for p in d.rglob('*') if p.is_file()}
    assert files(full) == files(repeat)
    assert subprocess.run([*cmd, image, '--output', full], capture_output=True).returncode != 0
    focus(image, full, 'Focused')
    declarations = analyze(image, 'Declarations', '--method-limit', '0')
    assert not list((declarations / 'Implementations').iterdir())
    named = analyze(source_image, 'Named')
    named_bodies = decompile_methods(zword, out / 'direct-store', source_image, symbol_table, NAMED)
    named_classes = compare(named, reference, symbol_table, named_bodies, stripped=False)
    check_dispatch(named, branches, args.arch)
    focus(source_image, named, 'NamedFocused')
    print(args.arch, 'dispatcher evidence: 10/10 cases, 7 method edges, 3 signal edges to the shared import stub')
    check_behavior(named_bodies, stripped_bodies, symbol_table, args.qt_sdk.resolve(), args.arch, out, named_classes)
    print(args.arch, 'repeat, no overwrite, overload, declaration-only, exact symbol checks passed')


if __name__ == '__main__':
    main()
