#!/usr/bin/env python3
"""Repeat static UI metadata queries on a local universal Mach-O. Print only aggregates."""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
from statistics import median
import subprocess
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('image', type=Path)
    parser.add_argument('--store', required=True, type=Path)
    parser.add_argument('--name', action='append', required=True, help='exact UI class name, repeatable')
    parser.add_argument('--arch', action='append', choices=('x86_64', 'arm64'))
    parser.add_argument('--rounds', type=int, default=3)
    args = parser.parse_args()
    if args.rounds < 2:
        parser.error('need at least two rounds')
    for arch in args.arch or ['x86_64', 'arm64']:
        times = defaultdict(list)

        def run(command, *pos, label=None):
            t = time.perf_counter_ns()
            result = subprocess.run([args.zword.resolve(), command, *pos, '--store', args.store,
                                     '--budget-ms', '120000'], capture_output=True, check=True)
            times[label or command].append((time.perf_counter_ns() - t) / 1e6)
            data = json.loads(result.stdout)
            if data['status'] not in ('complete', 'partial', 'ready'):
                raise RuntimeError(f"{command} status {data['status']}")
            return data

        prepared = run('prepare', args.image, '--image', arch, '--wait')
        assert prepared['image_selection']['architecture'] == arch
        view = prepared['binary_id']
        functions = set()
        for name in args.name:
            result = run('find-string', view, name, '--exact')
            for item in result['strings']:
                functions.update(row['address'] for row in item['functions'][:2])
        if not functions:
            raise RuntimeError('no attributed UI class references')
        previous = None
        states = Counter()
        for i in range(args.rounds):
            rows = []
            for address in sorted(functions):
                calls = run('callees', view, address, '--limit', '256')
                d = run('decompile', view, address, '--detail', 'full',
                        label='first' if not i else 'repeat')
                if not d.get('complete_text'):
                    raise RuntimeError('incomplete text page')
                rows.append((d['status'], d['analysis_status'], calls['total'],
                             hashlib.sha256(d['pseudocode'].encode()).hexdigest()))
                if not i:
                    states[d['status']] += 1
            if previous is not None and previous != rows:
                raise RuntimeError('output differs across rounds')
            previous = rows
        print(json.dumps({'architecture': arch, 'samples': len(functions), 'rounds': args.rounds,
                          'status': states, 'consistent': True, 'median_ms': {
                              k: round(median(v), 2) for k, v in times.items()}}))


if __name__ == '__main__':
    main()
