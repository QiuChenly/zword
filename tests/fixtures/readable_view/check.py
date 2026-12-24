#!/usr/bin/env python3
"""Check line-aligned parameter views on self-built Mach-O inputs. No image runs."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile


def run(*argv):
    return subprocess.check_output(argv, text=True, timeout=90)


def check(engine, root, arch):
    image = root / f'{arch}.dylib'
    run('xcrun', 'clang', '-arch', arch, '-O2', '-dynamiclib', Path(__file__).with_name('uses.c'), '-o', image)
    symbols = {name.removeprefix('_'): hex(int(addr, 16)) for addr, _, name in
               (row.split() for row in run('xcrun', 'nm', '-nU', image).splitlines())}
    store = root / 'store'
    prepared = json.loads(run(engine, 'prepare', image, '--store', store, '--no-strings', '--wait', '--budget-ms', '60000'))
    assert prepared['status'] == 'ready'
    results = {}
    for name in ('inspect_pair', 'pass_pair', 'store_twice', 'store_and_report', 'mixed_stores', 'keep_word'):
        command = [engine, 'decompile', prepared['binary_id'], symbols[name], '--store', store, '--budget-ms', '60000']
        native = json.loads(run(*command, '--detail', 'full'))
        evidence = json.loads(run(*command, '--detail', 'full', '--evidence'))
        text = native['pseudocode']
        view = native['readable_view']
        assert native['complete_text'] and evidence['complete_text'], name
        assert native['graph']['artifact_id'] == evidence['graph']['artifact_id'], name
        assert text == ''.join(line['text'] + '\n' for line in evidence['lines']), name
        assert hashlib.sha256(text.encode()).hexdigest() == view['native_sha256'], name
        assert evidence['readable_view'] == view and len(view['text'].splitlines()) == len(evidence['lines']), name
        assert 'readable_view' not in json.loads(run(*command, '--detail', 'brief')), name
        assert 'readable_view' not in json.loads(run(*command, '--detail', 'full', '--offset', '1')), name
        results[name] = view
    record, operation = results['inspect_pair']['parameters']
    accesses = record['accesses']
    assert len(accesses) == 5 and all(a['operation'] == 'read' and a['address'] for a in accesses)
    assert {(a['field'], a['offset'], a['bits']) for a in accesses} == {('field_0', 0, 8), ('field_8', 8, 64)}
    assert record['callers'][0]['caller_abi_slot'] == 1 and operation['callers'][0]['constant'] == '0x5'
    assert record['callers'][0]['function'] == symbols['pass_pair']
    assert record['callers'][0]['site'] == operation['callers'][0]['site']
    writes = results['store_and_report']
    assert writes['text'].count('**outputSlot =') == 2 and 'uint32_t **outputSlot' in writes['text']
    for name in ('mixed_stores', 'keep_word'):
        assert 'display_type' not in results[name]['parameters'][0], name
    print(arch, '6/6 native and evidence views, 5/5 typed loads, 1/1 caller, 2/2 stores, 2/2 fallbacks')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('engine', type=Path)
    args = parser.parse_args()
    if not __debug__:
        parser.error('assertions must be enabled')
    with tempfile.TemporaryDirectory(prefix='zword-readability-') as tmp:
        for arch in ('x86_64', 'arm64'):
            check(args.engine.resolve(), Path(tmp), arch)


if __name__ == '__main__':
    main()
