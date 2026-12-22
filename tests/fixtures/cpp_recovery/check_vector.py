#!/usr/bin/env python3
"""Check secondary dispatch and libc++ vector storage on our own vector.cpp only."""
import argparse
import json
from pathlib import Path
import re
import subprocess


SOURCE = Path(__file__).with_name('vector.cpp').resolve()
CXX = ['xcrun', 'clang++', '-std=c++20', '-O2', '-g0', '-mmacosx-version-min=13']


def run(*args):
    return subprocess.check_output(args, text=True, timeout=60)


def require(condition, detail):
    if not condition:
        raise ValueError(detail)


def layout(dump):
    # Measure each target independently. These libc++ implementation names
    # are solely an oracle. Never pass the dump or the source to the engine.
    record = dump.split('| struct Series\n', 1)[1].split('\n\n', 1)[0]

    def offset(pattern):
        found = re.findall(r'^ *([0-9]+) \| +'+pattern+r' *$', record, re.M)
        require(len(found) == 1, f'unsupported compiler layout for {pattern}: {record}')
        return int(found[0])

    primary = offset(r'struct Count \(primary base\)')
    secondary = offset(r'struct Storage \(base\)')
    vector = offset(r'class std::(?:__1::)?vector<int> values')
    words = [offset(r'pointer __'+name+'_') for name in ('begin', 'end', 'cap')]
    size = int(re.search(r'\[sizeof=(\d+),', record)[1])
    require(primary == 0 < secondary < vector == words[0] < words[1] < words[2] < size, record)
    return secondary, vector, words, size


def compile_entry(out, name, body, receiver, ends, size):
    # Compile the export verbatim and verify actual C field offsets and widths
    # before replay. The secondary entry expects a pointer to the base subobject.
    source = out / (name + '.c')
    source.write_text(body)
    signature = re.search(r'^uint64_t (\w+)\((struct \w+) \*\w+\) \{', body, re.M)
    require(signature and 'analysis_status: complete' in body, body)
    function, tag = signature.groups()
    fields = re.findall(r'\buint64_t (field_\w+);', body)
    require(len(fields) == len(ends) and all('->'+field in body for field in fields), body)
    driver = [f'#include "{source.name}"', '#include <string.h>',
              f'_Static_assert(sizeof({tag}) <= {size - receiver}, "receiver extent");']
    for field, at in zip(fields, ends):
        driver.append(f'_Static_assert(offsetof({tag}, {field}) + {receiver} == {at} && '
                      f'sizeof((({tag} *)0)->{field}) == 8, "vector storage word");')
    driver += [f'uint64_t replay_{name}(const void *bytes) {{', f'    {tag} object;',
               '    memcpy(&object, bytes, sizeof(object));', f'    return {function}(&object);', '}']
    wrapper = out / (name + '_driver.c')
    wrapper.write_text('\n'.join(driver) + '\n')
    obj = out / (name + '.o')
    run('xcrun', 'clang', '-std=c11', '-O2', '-mmacosx-version-min=13', '-c', wrapper, '-o', obj)
    return obj


def check(cli, root, arch):
    out = root / arch
    out.mkdir()
    ref, image = out / 'reference', out / 'stripped'
    dump = run(*CXX, '-arch', arch, '-Wl,-dead_strip', '-Xclang', '-fdump-record-layouts',
               SOURCE, '-o', ref)
    secondary, vector, (begin, end, cap), size = layout(dump)
    run('xcrun', 'strip', '-o', image, ref)
    run('xcrun', 'codesign', '-f', '-s', '-', image)
    symbols = run('xcrun', 'nm', '-Un', ref)
    stripped = run('xcrun', 'nm', '-U', image)

    def address(name):
        hits = re.findall(rf'^([\da-fA-F]+) [tT] __Z{name}$', symbols, re.M)
        require(len(hits) == 1 and '__Z'+name not in stripped, name)
        return int(hits[0], 16)

    options = ['--store', root / 'store', '--budget-ms', '60000', '--no-debug-info', '--no-annotations']
    detail = json.loads(run(cli, 'class', image, 'Series', *options))
    row = detail['class']
    require(detail['abi'] == 'itanium' and row['source'] == 'itanium_rtti', detail)
    bases = [(b['name'], b['offset'], b['virtual'], b['direct']) for b in row['bases']]
    require(bases == [('Count', 0, False, True), ('Storage', secondary, False, True)], bases)
    tables = sorted(row['vtables'], key=lambda t: t['offset'])
    require([(t['offset'], t['slot_count']) for t in tables] == [(0, 2), (secondary, 1)], tables)
    slots = [s for t in tables for s in t['slots']]
    targets = [int(s['target'], 16) for s in slots]
    require(targets == [address('NK6Series5countEv'), address('NK6Series8capacityEv'),
                        address(f'Thn{secondary}_NK6Series8capacityEv')], slots)

    # Only the symbol-bearing dispatcher's signature names the two static types.
    # Cross-check both views, including the persisted answer in a second process.
    inspect = hex(address('7inspectRK5CountRK7Storage'))
    calls = json.loads(run(cli, 'callees', ref, inspect, *options))['virtual_callees']['calls']
    view = json.loads(run(cli, 'decompile', ref, inspect, *options))['classes']['virtual_calls']
    require(calls == view and len(calls) == 2, (calls, view))
    for call, base, target in zip(calls, ('Count', 'Storage'), (targets[0], targets[2])):
        require(call['class'] == base and call['basis'] == 'parameter_type' and call['slot'] == 0
                and [(o['class'], int(o['target'], 16)) for o in call['overriders']] == [('Series', target)], call)
    require(len({s['name'] for s in slots}) == 3, slots)
    unknown = json.loads(run(cli, 'decompile', image, inspect, *options))['classes']
    sites = [{'site': call['site'], 'slot': call['slot']} for call in calls]
    require(not unknown['virtual_calls'] and unknown['unresolved'] == sites, unknown)

    entries = [('count', 0, [begin, end]), ('capacity', 0, [begin, cap]),
               ('secondary', secondary, [begin, cap])]
    objects = []
    for slot, (name, receiver, words) in zip(slots, entries):
        body = run(cli, 'decompile', image, slot['target'], '--emit-c', *options)
        objects.append(compile_entry(out, name, body, receiver, words, size))
    oracle = out / 'host'
    run(*CXX, '-DVECTOR_ORACLE', f'-DOBJECT_SIZE={size}', f'-DSECONDARY_OFFSET={secondary}',
        f'-DVECTOR_OFFSET={vector}', SOURCE, *objects, '-o', oracle)
    cases, distinct, *matches = map(int, run(oracle).split())
    require(cases == 8 * 258 and distinct > 0 and len(matches) == len(entries), (cases, distinct, matches))
    report = {'architecture': arch, 'bases': [len(bases), 2], 'slots': [len(slots), 3],
              'symbol_overriders': [len(calls), 2], 'storage_words': [len({begin, end, cap}), 3],
              'host_calls': [sum(matches), cases * len(entries)], 'length_differs_from_capacity': [distinct, cases]}
    (out / 'score.json').write_text(json.dumps(report, indent=2) + '\n')
    (out / 'evidence.json').write_text(json.dumps({'class': row, 'calls': calls, 'matches': matches,
                                                  'vector_words': [begin, end, cap]}, indent=2) + '\n')
    print(report, flush=True)
    require(matches == [cases] * len(entries), matches)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path, help='trusted locally built CLI')
    parser.add_argument('output', type=Path, help='new private output directory')
    args = parser.parse_args()
    args.output.mkdir(mode=0o700)
    for target in ('x86_64', 'arm64'):
        check(args.zword.resolve(), args.output.resolve(), target)
