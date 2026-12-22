#!/usr/bin/env python3
"""Apple C++ recovery and executable differential tests on panels.cpp only."""
import argparse
import json
from pathlib import Path
import random
import re
import struct
import subprocess


HERE = Path(__file__).resolve().parent
OWNERS = ('Viewport', 'Gauge', 'Swatches')
MEMBERS = ('project', 'select', 'update', 'summary')
MAX = (1 << 64) - 1
INPUT = struct.Struct('<6Q')
OUTPUT = struct.Struct('<5Q')


def run(*cmd, data=b'', timeout=45):
    return subprocess.run(cmd, input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          check=True, timeout=timeout).stdout


def compile_model(dest, arch=None):
    options = ['-std=c++20', '-O2', '-g0', '-mmacosx-version-min=13', '-Wl,-dead_strip']
    options += ['-arch', arch] if arch else ['-DLAYOUT_ORACLE']
    run('xcrun', 'clang++', *options, HERE / 'panels.cpp', '-o', dest)


def vectors():
    # Include hit testing, zero divisors, full-width divisions, wrapped
    # arithmetic and every array index. A single seed keeps failures repeatable.
    rng = random.Random(0xCBC)
    edge = (0, 1, 2, 3, 4, 15, 1 << 31, (1 << 32) - 1, 1 << 32, 1 << 63, MAX - 1, MAX)
    items = [(0, 0, 0, 0, index, MAX) for index in range(8)]
    for i, x in enumerate(edge):
        for j, y in enumerate(edge):
            items.append((edge[j], edge[i], x, y, x, y))
            items.append((x, y, 8, 8, (x + j) & MAX, (y + i) & MAX))
    for bits in (8, 32, 64):
        items.extend(tuple(rng.getrandbits(bits) for _ in range(6)) for _ in range(512))
    return b''.join(INPUT.pack(*item) for item in items)


def native_layout(oracle):
    layouts = []
    for line in run(oracle).splitlines():
        size, *values = map(int, line.split())
        assert len(values) == 8 and size == OUTPUT.size
        layouts.append((size, set(zip(values[::2], values[1::2]))))
    assert len(layouts) == len(OWNERS)
    return layouts


def reference_methods(exe):
    # Source labels are for scoring only. A stripped image and addresses
    # returned by `class` are the sole inputs to every decompilation.
    table = run('xcrun', 'nm', '-Un', exe).decode()
    result = {}
    for owner in OWNERS:
        for method in MEMBERS:
            name = f'__ZN6panels{len(owner)}{owner}{len(method)}{method}Eyy'
            hits = re.findall(rf'^([\da-fA-F]+) [tT] {name}$', table, re.M)
            if len(hits) != 1:
                raise ValueError(f'expected a unique reference for {name}')
            result[owner, method] = int(hits[0], 16)
    return result


# Keep the emitted C verbatim in its own translation unit. The driver passes
# object storage and two arguments. It also records writes to every data word.
DRIVER = '''
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "body.c"
int main(int argc, char **argv) {
    if (argc == 2) {
        LAYOUT
        return 0;
    }
    uint64_t input[6];
    uint64_t *data = malloc(5 * sizeof(uint64_t));
    if (data == NULL) return 1;
    while (fread(input, sizeof(input), 1, stdin)) {
        data[0] = UINT64_C(0xdeadcafe);
        memcpy(data + 1, input, 4 * sizeof(uint64_t));
        uint64_t result = FUNC(SELF, input[4], input[5]);
        if (data[0] != UINT64_C(0xdeadcafe)) return 2;
        fwrite(&result, sizeof(result), 1, stdout);
        fwrite(data + 1, 4 * sizeof(uint64_t), 1, stdout);
    }
    free(data);
    return 0;
}
'''


def execute(folder, body, inputs):
    (folder / 'body.c').write_bytes(body)
    text = body.decode()
    match = re.search(r'^uint64_t (\w+)\(([^,]+), (?:uint32_t|uint64_t) \w+, '
                      r'(?:uint32_t|uint64_t) \w+\) \{', text, re.M)
    if not match:
        raise ValueError('unexpected method ABI')
    function, first = match.groups()
    record = re.fullmatch(r'(struct \w+) \*\w+', first)
    if record:
        receiver = '(void *)data'
    elif re.fullmatch(r'uint64_t \w+', first):
        receiver = '(uintptr_t)data'
    else:
        raise ValueError('unknown receiver')
    checks = []
    if record:
        tag = record[1]
        declaration = re.search(rf'^{tag} \{{([^}}]*)\}};', text, re.M)
        if not declaration:
            raise ValueError('missing receiver declaration')
        for field in re.findall(r'\b(field_\w+);', declaration[1]):
            checks.append(f'printf("%zu %zu\\n", offsetof({tag}, {field}), sizeof((({tag} *)0)->{field}));')
    driver = DRIVER.replace('FUNC', function).replace('SELF', receiver).replace('LAYOUT', '\n'.join(checks))
    (folder / 'driver.c').write_text(driver)
    exe = folder / 'run'
    run('xcrun', 'clang', '-std=c11', '-O2', '-fno-strict-aliasing', folder / 'driver.c', '-o', exe)
    fields = {tuple(map(int, line.split())) for line in run(exe, 'layout').splitlines()}
    output = run(exe, data=inputs, timeout=5)
    if len(output) != len(inputs) // INPUT.size * OUTPUT.size:
        raise ValueError('output length differs')
    return output, fields


def matches(result, reference):
    if len(result) != len(reference):
        raise ValueError('incomplete results')
    return sum(a == b for a, b in zip(OUTPUT.iter_unpack(result), OUTPUT.iter_unpack(reference)))


def verify_comparator(reference):
    # Negative controls use private copies of the output bytes and never
    # modify or replace any generated implementation used in the score.
    for word in range(5):
        altered = bytearray(reference)
        altered[word * 8] ^= 1
        if matches(altered, reference) != len(reference) // OUTPUT.size - 1:
            raise ValueError(f'comparison missed an error in output word {word}')


def write_footprint(output):
    # Probe the indexed mutation with all-zero input and a word of 0xff.
    # Only claim array lanes when each write touches exactly one whole word.
    slots = []
    for i in range(8):
        _, *words = OUTPUT.unpack_from(output, i * OUTPUT.size)
        if words.count(MAX) != 1 or words.count(0) != len(words) - 1:
            return set()
        slots.append((8 + 8 * words.index(MAX), 8))
    return set(slots)


def check(cli, root, arch, inputs, expected, layouts):
    out = root / arch
    out.mkdir()
    image, ref = out / 'stripped', out / 'reference'
    compile_model(ref, arch)
    run('xcrun', 'strip', '-o', image, ref)
    run('xcrun', 'codesign', '-f', '-s', '-', image)
    table = run('xcrun', 'nm', '-U', image).decode()
    if any(f'{len(m)}{m}Eyy' in table for m in MEMBERS):
        raise ValueError('unstripped method symbol')
    labels = reference_methods(ref)
    options = ['--store', root / 'store', '--budget-ms', '60000', '--no-debug-info', '--no-annotations']
    inventory = json.loads(run(cli, 'classes', image, *options))
    (out / 'classes.json').write_text(json.dumps(inventory, indent=2))
    classes = {c['name'] for c in inventory['classes'] if c['source'] == 'itanium_rtti'}
    truth = {'panels::' + owner for owner in (*OWNERS, 'Panel')}
    summary = {'classes': [len(classes & truth), len(classes | truth)], 'bases': [0, len(OWNERS)],
               'slots': [0, len(labels)], 'complete': [0, len(labels)], 'behavior': [0, len(labels)],
               'vectors': [0, len(labels) * (len(inputs) // INPUT.size)],
               'direct_fields': [0, 0], 'indexed_words': [0, 0], 'extents': [0, len(OWNERS)]}
    methods = []
    links = [f'# C++ methods ({arch})', '', '[RTTI](classes.json) · [Checks](score.json)', '',
             'The implementation links use the recovered virtual slot order.',
             'Only the separate test results supply the source method names.']
    for i, owner in enumerate(OWNERS):
        name = 'panels::' + owner
        info = json.loads(run(cli, 'class', image, name, *options)).get('class', {})
        (out / (owner + '.json')).write_text(json.dumps(info, indent=2))
        bases = [(b['name'], b['offset'], b['virtual']) for b in info.get('bases', [])]
        summary['bases'][0] += bases == [('panels::Panel', 0, False)]
        tables = info.get('vtables', [])
        slots = tables[0]['slots'] if len(tables) == 1 and tables[0]['offset'] == 0 else []
        summary['slots'][1] += max(0, len(slots) - len(MEMBERS))
        positions = set()
        links.extend(['', f'## [{name}]({owner}.json)', ''])
        for slot, label in enumerate(MEMBERS):
            folder = out / owner / f'slot_{slot}'
            folder.mkdir(parents=True)
            row = {'class': owner, 'slot': slot, 'reference_name': label, 'matches': 0}
            methods.append(row)
            try:
                address = slots[slot]['target']
                if slots[slot]['index'] != slot or int(address, 16) != labels[owner, label]:
                    raise ValueError('wrong slot address')
                summary['slots'][0] += 1
                row['address'] = address
                body = run(cli, 'decompile', image, address, '--emit-c', *options)
                row['complete'] = b'analysis_status: complete' in body and b' status: complete ' in body
                summary['complete'][0] += row['complete']
                result, fields = execute(folder, body, inputs)
                reference = expected[i, slot]
                row['matches'] = matches(result, reference)
                summary['vectors'][0] += row['matches']
                summary['behavior'][0] += result == reference
                if owner == 'Swatches':
                    positions.update(write_footprint(result))
                else:
                    positions.update(fields)
            except (IndexError, KeyError, ValueError, TypeError, subprocess.SubprocessError) as error:
                row['error'] = str(error)
                if isinstance(error, subprocess.CalledProcessError):
                    (folder / 'stderr.txt').write_bytes(error.stderr)
            path = folder / 'body.c'
            if path.is_file():
                links.append(f'- [slot {slot}]({path.relative_to(out)}) · `{address}` · '
                             f'{row["matches"]}/{len(inputs) // INPUT.size} cases')
            else:
                links.append(f'- slot {slot} unavailable')
        size, source = layouts[i]
        metric = summary['indexed_words' if owner == 'Swatches' else 'direct_fields']
        metric[0] += len(positions & source)
        metric[1] += len(positions | source)
        extent = max((a + b for a, b in positions), default=0)
        summary['extents'][0] += extent == size
        evidence = 'Observed indexed writes' if owner == 'Swatches' else 'Inferred struct fields'
        links.extend(['', f'{evidence} in bytes (offset, width) `{sorted(positions)}`.',
                      f'Largest observed end {extent} bytes. Native size {size} bytes.'])
    (out / 'README.md').write_text('\n'.join(links) + '\n')
    (out / 'score.json').write_text(json.dumps({'totals': summary, 'methods': methods}, indent=2))
    print(arch, summary, flush=True)
    return all(total and 100 * correct >= 99 * total for correct, total in summary.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path, help='trusted locally built CLI')
    parser.add_argument('output', type=Path, help='new private directory under /private/tmp')
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(mode=0o700)
    inputs = vectors()
    native = root / 'native'
    compile_model(native)
    layouts = native_layout(native)
    expected = {}
    for i in range(len(OWNERS)):
        for slot in range(len(MEMBERS)):
            buf = run(native, str(i), str(slot), data=inputs)
            assert len(buf) == OUTPUT.size * (len(inputs) // INPUT.size)
            expected[i, slot] = buf
    verify_comparator(expected[0, 2])
    scores = [check(args.zword.resolve(), root, arch, inputs, expected, layouts)
              for arch in ('x86_64', 'arm64')]
    if not all(scores):
        raise SystemExit(1)


if __name__ == '__main__':
    main()
