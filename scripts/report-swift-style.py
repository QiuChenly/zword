#!/usr/bin/env python3
"""Report Swift-language pseudocode style for Swift methods with zword.

A thin report wrapper around `scripts/check-objc-main.py --json`: it runs the
same static review (never copying or executing the binary), then prints a
concise table of the Swift-style metrics for every reviewed Swift-defined
method plus the `--focus` / `--symbol` functions. Nothing about a particular
sample is stored here; the target is passed by path.

    python3 -I -B scripts/report-swift-style.py --engine <zword> \
        --app <path.app> --samples 40 \
        --focus 0x10000aed0 --symbol dissolveFolder \
        --json /tmp/swift-style.json
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent


def count(values):
    total = sum(values)
    nonzero = sum(1 for value in values if value)
    return f'{total} (in {nonzero}/{len(values)} methods)'


def format_style(style, width=0):
    values = (f'func={int(style["swift_header"])} let/var={style["let_var"]} '
              f'c_types={style["c_types"]} casts={style["c_casts"]} '
              f'rt={style["swift_runtime"]} self={style["self_fields"]} '
              f'foff={style["field_offset"]} meta={style["metadata"]} '
              f'stdlib={style["raw_stdlib"]} long={style["long_ids"]} '
              f'opaque={style["opaque"]} inferred={style["inferred"]} '
              f'hex={style["raw_strings"]} lines={style["lines"]}')
    return values


def print_rows(rows, title):
    if not rows:
        return
    print(f'=== {title} ({len(rows)} rows) ===')
    for row in rows:
        style = row.get('style')
        if style is None:
            print(f'  {row.get("arch", "?"):6s} {row.get("address", ""):12s} '
                  f'{row.get("symbol", "")}: error {row.get("error", "")}')
            continue
        if row.get('entry'):
            print(f'  {row.get("arch", "?"):6s} {row.get("address", ""):12s} entry  '
                  f'{row.get("symbol", "")} (not counted as a Swift method)')
            print(f'      {format_style(style)}')
            continue
        score = f'{style["property_score"]}/{style["property_total"]}'
        print(f'  {row.get("arch", "?"):6s} {row.get("address", ""):12s} {score:6s} '
              f'{row.get("symbol", "")}  [{row.get("kind", "")}]')
        print(f'      {format_style(style)}')
        print(f'      header: {style.get("header", "")}')


def slice_rows(slice_record):
    rows = []
    for row in slice_record.get('methods', []):
        if row.get('style'):
            rows.append(dict(row, arch=slice_record.get('arch')))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--engine', type=Path, default=os.environ.get('ZWORD_ENGINE'))
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--app', type=Path)
    target.add_argument('--binary', type=Path)
    parser.add_argument('--samples', type=int, default=40)
    parser.add_argument('--all', action='store_true')
    parser.add_argument('--pattern', action='append', default=[])
    parser.add_argument('--focus', action='append', default=[])
    parser.add_argument('--symbol', action='append', default=[])
    parser.add_argument('--store', type=Path)
    parser.add_argument('--budget-ms', type=int, default=60000)
    parser.add_argument('--json', type=Path, help='write the full per-method report (default: temporary)')
    parser.add_argument('--allow-single-slice', action='store_true')
    parser.add_argument('--detail', action='store_true', help='list every Swift-method row')
    args = parser.parse_args()
    if args.engine is None:
        parser.error('--engine or ZWORD_ENGINE is required')
    command = [sys.executable, '-I', '-B', str(HERE / 'check-objc-main.py'),
               '--engine', str(args.engine), '--samples', str(args.samples),
               '--budget-ms', str(args.budget_ms)]
    command += ['--app', str(args.app)] if args.app is not None else ['--binary', str(args.binary)]
    if args.all:
        command.append('--all')
    if args.allow_single_slice or args.binary is not None and not args.app:
        command.append('--allow-single-slice')
    for value in args.pattern:
        command += ['--pattern', value]
    for value in args.focus:
        command += ['--focus', value]
    for value in args.symbol:
        command += ['--symbol', value]
    if args.store is not None:
        command += ['--store', str(args.store)]
    json_path = args.json
    temp = None
    if json_path is None:
        import tempfile
        temp = tempfile.mkdtemp(prefix='zword-swift-style-')
        json_path = Path(temp) / 'report.json'
    command += ['--json', str(json_path)]
    if args.store is None:
        # The CLI requires a store below a private directory whose ancestors
        # are not group/world writable. The system temporary directory and
        # build-environment $TMPDIR can fail that check, so prefer a fresh
        # directory under the user's cache directory when it is available.
        import tempfile
        base = Path.home() / 'Library' / 'Caches' / 'zword'
        parent = str(base) if base.is_dir() else None
        command += ['--store', tempfile.mkdtemp(prefix='swift-style-store-', dir=parent)]
    result = subprocess.run(command, capture_output=True, text=True)
    if not json_path.is_file():
        print(result.stdout[-4000:])
        print(result.stderr[-2000:], file=sys.stderr)
        return result.returncode or 1
    report = json.loads(json_path.read_text())
    # Main-gate failures are reported by check-objc-main.py itself (the
    # fixture delegate binary has no AppKit main); this report is the
    # Swift-style metrics only. A private temporary store is used when the
    # caller passes no --store, because the system temporary directory is
    # world-writable and the CLI rejects stores below it.
    for slice_record in report.get('slices', []):
        arch = slice_record.get('arch')
        style = slice_record.get('swift_style') or {}
        summary = slice_record.get('summary') or {}
        main_row = slice_record.get('main') or {}
        print(f'=== slice {slice_record.get("image")} ({arch}) ===')
        entry = main_row.get('entry_style')
        if entry:
            print(f'  main entry style (not a Swift method): func={int(entry["swift_header"])} '
                  f'c_types={entry["c_types"]} casts={entry["c_casts"]} '
                  f'rt={entry["swift_runtime"]} foff={entry["field_offset"]} '
                  f'stdlib={entry["raw_stdlib"]} long={entry["long_ids"]} lines={entry["lines"]}')
        if style.get('swift_methods'):
            met = style['properties']
            count_swift = style['swift_methods']
            print(f'  swift methods: {count_swift}; properties met '
                  f'{style["property_score"]}/{style["property_max"]} '
                  f'({100.0 * style["property_score"] / max(1, style["property_max"]):.1f}%)')
            print('  properties: ' + ', '.join(f'{key}={value}/{count_swift}'
                                              for key, value in met.items()))
            totals = style['totals']
            print('  totals: ' + ', '.join(f'{key}={value}' for key, value in totals.items()))
        issues = summary.get('occurrences') or {}
        if issues:
            print('  issue occurrences: ' + ', '.join(f'{k}={v}' for k, v in issues.items()))
        rows = slice_rows(slice_record)
        if args.detail:
            print_rows(rows, f'{arch} Swift methods')
        print_rows(slice_record.get('focus') or [], f'{arch} focus')
    if len(report.get('slices', [])) < 2:
        return 0
    # Combined focus totals across slices.
    focus = [dict(row, arch=slice_record.get('arch'))
             for slice_record in report.get('slices', [])
             for row in (slice_record.get('focus') or []) if row.get('style')]
    if not focus:
        return 0
    print(f'=== Swift-style focus totals ({len(focus)} rows) ===')
    met = sum(row['style']['property_score'] for row in focus)
    maximum = sum(row['style']['property_total'] for row in focus)
    print(f'  properties met {met}/{maximum} ({100.0 * met / maximum:.1f}%)')
    for key in ('swift_header', 'let_var', 'c_types', 'c_casts', 'swift_runtime',
                'self_fields', 'field_offset', 'metadata', 'raw_stdlib', 'opaque',
                'inferred', 'raw_strings', 'long_ids', 'lines'):
        total = sum(row['style'][key] for row in focus)
        print(f'  {key}={total}', end='')
    print()
    return 0


if __name__ == '__main__':
    sys.exit(main())
