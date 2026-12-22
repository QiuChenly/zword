#!/usr/bin/env python3
"""Run the bundled Darwin Studio fixtures on x86_64 and arm64 with a trusted local CLI.

Requires macOS, Xcode and Python 3.10+. Use a fresh directory under a private
parent. Only the bundled fixtures are built. The C++ and Qt behavior checks
recompile recovered code on the host. Swift checks are structural and static.
Exit 0 means all requested checks passed, 1 means a check failed, 2 means a
usage or preflight error. Omitting --qt records a partial run.
"""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / 'tests' / 'fixtures'
SWIFT = FIXTURES / 'swift_project'
ARCHES = ('x86_64', 'arm64')


def engine_digest(engine):
    digest = hashlib.sha256()
    with Path(engine).open('rb') as binary:
        for chunk in iter(lambda: binary.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def validate_report(report, version, engine):
    """Validate the optional packaging gate against the actual CLI on disk."""
    checks = report.get('checks', {})
    required = {suite: set(ARCHES) for suite in ('accessors', 'branches', 'cpp', 'cpp-vector', 'storage')}
    required.update({f'{suite}-{arch}': {arch} for suite in ('swift', 'ivars', 'abi', 'qt') for arch in ARCHES})
    if (report.get('engine') != version or report.get('status') != 'passed'
            or any(r.get('status') != 'passed' for r in checks.values())
            or any(set(checks.get(key, {}).get('targets', {})) != targets for key, targets in required.items())):
        raise ValueError('Studio report is incomplete, failed or for a different engine version')
    if report.get('engine_sha256') != engine_digest(engine):
        raise ValueError('Studio report does not match the tested executable')
    if 'baseline' in report:
        projects = report['baseline']['projects']
        labels = {f'{case}-{arch}' for case in ('Pure', 'Mixed', 'accessors', 'branches', 'storage-13', 'storage-15')
                  for arch in ARCHES}
        if not labels.issubset(projects) or any(r.get('status') != 'passed' or r.get('lost') != 0
                                               for r in projects.values()):
            raise ValueError('Studio baseline comparison is incomplete or lost expressions')


def index(folder, arch):
    data = json.loads((folder / 'index.json').read_text())
    if data['architecture'] != arch:
        raise ValueError(f'{folder.name} expected {arch}, got {data["architecture"]}')
    return data


def numbers(text, pattern):
    match = re.search(pattern, text, re.MULTILINE)
    if not match:
        raise ValueError(f'missing fixture result matching {pattern!r}')
    return [int(n) for n in match.groups()]


def swift_methods(data):
    # Count metadata rows, including skipped entries and bridge methods.
    # These are neither distinct addresses nor a source method inventory.
    rows = 0
    for decl in data['declarations']:
        methods = decl.get('methods', [])
        if isinstance(methods, dict):
            rows += sum(len(methods.get(key, [])) for key in ('instance', 'class'))
        else:
            rows += len(methods)
    bodies = data['implementations']
    attempted = data['methods_attempted']
    if not (len(bodies) == data['method_bodies'] <= attempted <= rows):
        raise ValueError('inconsistent Swift method counts')
    return {'attempted_per_row': [attempted, rows], 'fragments_per_attempt': [len(bodies), attempted],
            'complete_per_row': [sum(m['body_status'] == 'complete' for m in bodies), rows],
            'expressions_per_row': [sum('source_view' in m for m in bodies), rows],
            'swift_ir_accessors_per_row': [sum(m.get('source_view', {}).get('basis') == 'swift_accessor_ir'
                                               for m in bodies), rows],
            'all_expression_rows': [sum(bool(m.get('source_path')) for m in bodies), rows],
            'objc_ir_expressions_per_row': [sum(m.get('method_view', {}).get('kind') in
                                                ('objc_super_send', 'objc_field_access') for m in bodies), rows]}


def swift_score(folder, arch, log):
    result = {}
    for variant in ('Pure', 'Mixed'):
        # The checker verifies repeated exports byte for byte. Count each variant once.
        part = log.split(f'{arch} {variant} remaining defined symbols', 1)[1].split('first seconds', 1)[0]
        hits, total, extra = numbers(part, r'^structural matches (\d+) / (\d+) unexpected (\d+)')
        data = index(folder / f'{variant}-1', arch)
        result[variant] = {'declaration_and_field_facts': [hits, total], 'unexpected': extra,
                           'methods': swift_methods(data)}
    return result


def storage_score(folder, arch, log):
    result = {}
    for deployment in ('15', '13'):
        tag = f'{arch}-{deployment}'
        resolved, total, matched, count = numbers(
            log, rf'^{tag} mutex (\d+) / (\d+), storage (\d+) / (\d+), expressions ')
        data = index(folder / tag / 'Project', arch)
        if (resolved, total, matched, count) != (3, 3, 3, 3):
            raise ValueError(f'incomplete storage evidence for {tag}')
        result[deployment] = {'mutex_types': [resolved, total], 'storage': [matched, count],
                              'methods': swift_methods(data)}
        if deployment == '13':
            rejected = numbers(log, rf'^{arch} unexpected provider rejected (\d+) / (\d+)$')
            if rejected != [3, 3]:
                raise ValueError(f'unexpected provider accepted for {tag}')
            result[deployment]['wrong_provider_rejected'] = rejected
    return result


def integer_behavior(path, expected, total):
    result = json.loads(path.read_text())
    scores = result['methods']
    if (set(scores) != expected or any(type(v) is not list or len(v) != 2 or
            any(type(n) is not int for n in v) or v[1] != 2320 or not 0 <= v[0] <= v[1]
            for v in scores.values()) or [sum(values) for values in zip(*scores.values())] != result['calls']):
        raise ValueError(f'inconsistent comparison counts in {path.name}')
    matched = sum(hits == n for hits, n in scores.values())
    if matched != len(scores) or result['first_error']:
        raise ValueError(f'behavior mismatch, see {path}')
    return {'methods': [matched, total], 'calls': result['calls']}


def branch_score(folder, arch, log):
    data = index(folder / arch / 'Project', arch)
    expected = {'quote:limit:', 'change:limit:', 'settle:limit:'}
    methods = swift_methods(data)
    negatives, = numbers(log, rf'^{arch} branch comparisons .* negative controls (\d+)$')
    if (methods['all_expression_rows'] != [3, 4] or negatives != 1 or
            {m['method'] for m in data['implementations'] if m.get('source_path')} != expected):
        raise ValueError('inconsistent conditional method coverage')
    return {'methods': methods, 'negative_controls': negatives,
            'branch_host_oracle': integer_behavior(folder / arch / 'branches.json', expected, 4)}


def accessor_score(folder, arch, log):
    verified, negative, total = numbers(log, rf'^{arch} expressions verified (\d+) negative controls (\d+) implementation rows (\d+)')
    data = index(folder / arch / 'Project', arch)
    if total != len(data['implementations']):
        raise ValueError('inconsistent accessor method counts')
    original = [m for m in data['implementations'] if m['owner'] != 'Ledger']
    ledger = [m for m in data['implementations'] if m['owner'] == 'Ledger']
    methods = swift_methods(data)
    expected = {'available', 'charge:', 'adjusted:bonus:', 'capped:', 'minimum:'}
    if (len(original) != 13 or len(ledger) != 6 or negative != 5 or verified != 10 or
            methods['all_expression_rows'] != [verified, total] or
            {m['method'] for m in ledger if m.get('source_path')} != expected):
        raise ValueError('inconsistent accessor method coverage')
    return {'methods': methods, 'checked_expressions_per_fragment': [verified, total],
            'original_accessors_readable': [sum(bool(m.get('source_path')) for m in original), len(original)],
            'ledger_host_oracle': integer_behavior(folder / arch / 'ledger.json', expected, len(ledger)),
            'negative_controls': negative}


def cpp_score(folder, arch, log):
    report = json.loads((folder / arch / 'score.json').read_text())
    score = report['totals']
    # The checker records an error for every slot that could not be compared.
    compared = sum('error' not in method for method in report['methods'])
    return {'types_and_layout': {k: score[k] for k in
                                 ('classes', 'bases', 'direct_fields', 'indexed_words', 'extents')},
            'virtual_slots': score['slots'], 'complete_methods': score['complete'],
            'host_behavior': {'methods_compared': [compared, score['behavior'][1]],
                              'methods_matching': score['behavior'], 'vectors': score['vectors']}}


def vector_score(folder, arch, log):
    score = json.loads((folder / arch / 'score.json').read_text())
    expected = {'bases': 2, 'slots': 3, 'symbol_overriders': 2, 'storage_words': 3,
                'host_calls': 3 * 8 * 258}
    distinct, cases = score['length_differs_from_capacity']
    if (score['architecture'] != arch or cases != 8 * 258 or not 0 < distinct <= cases
            or any(score[key] != [count, count] for key, count in expected.items())):
        raise ValueError(f'inconsistent vector coverage for {arch}')
    return score


def qt_score(folder, arch, log):
    data = index(folder / 'Recovered', arch)
    methods = [m for c in data['declarations'] for m in c['methods']]
    classes, reflected, properties, enums = numbers(
        log, r'^moc records verified: (\d+) classes, (\d+) methods, (\d+) properties, (\d+) enum')
    results = json.loads((folder / 'behavior.json').read_text())
    behavior = results['host_behavior']
    if (len(methods) != reflected or results['architecture'] != arch
            or behavior['methods_compared'][1] != reflected or behavior['methods_matching'][1] != reflected):
        raise ValueError('inconsistent Qt method denominators')
    dispatchers = {m['target'] for m in methods if m.get('code_kind') == 'dispatcher'}
    direct = sum(m.get('code_kind') == 'method' and 'body_path' in m for m in methods)
    return {'moc_verified': {'classes': classes, 'methods': reflected, 'properties': properties,
                             'enums': enums},
            'stripped': {'shared_dispatchers': len(dispatchers), 'direct_methods': [direct, reflected]},
            'symbol_bearing_host_behavior': behavior}


def ivar_score(folder, arch, log):
    return {'source_field_types': numbers(log, rf'^{arch} source field matches (\d+) / (\d+)')}


def abi_score(folder, arch, log):
    # The independent ABI check also covers compiler-generated fields.
    data = json.loads(log.strip().splitlines()[-1])
    return {'abi_fields': [data['matched'], data['total']], 'extra': data['extra']}


def run_check(root, name, arches, command, score):
    path = root / f'{name}.log'
    result = {'status': 'failed', 'log': path.name, 'targets': {}}
    try:
        with path.open('x') as stream:
            proc = subprocess.run([sys.executable, '-I', '-B', '-u', *command], cwd=root,
                                  stdout=stream, stderr=subprocess.STDOUT)
        result['exit_code'] = proc.returncode
        text = path.read_text(errors='replace')
    except OSError as error:
        result['error'] = str(error)
        return result
    # Keep scores already produced when a later target fails in a shared checker.
    for arch in arches:
        try:
            result['targets'][arch] = score(root / name, arch, text)
        except (OSError, ValueError, LookupError, TypeError) as error:
            result['targets'][arch] = {'error': str(error)}
    if proc.returncode == 0 and all('error' not in target for target in result['targets'].values()):
        result['status'] = 'passed'
    return result


def compare_baseline(root, engine):
    """Re-export exactly the input files from this run with a separate store."""
    directory = root / 'baseline'
    directory.mkdir(mode=0o700)
    results = {}
    for arch in ARCHES:
        swift = root / f'swift-{arch}'
        cases = [(variant, swift / variant, swift / f'{variant}-1', ['--method-limit', '32'])
                 for variant in ('Pure', 'Mixed')]
        for suite, image in (('accessors', 'Shelves.dylib'), ('branches', 'Branching.dylib')):
            case = root / suite / arch
            cases.append((suite, case / image, case / 'Project', []))
        for version in ('13', '15'):
            case = root / 'storage' / f'{arch}-{version}'
            cases.append((f'storage-{version}', case / 'Sample.dylib', case / 'Project', []))
        for name, image, current, options in cases:
            label = f'{name}-{arch}'
            before = directory / label
            try:
                subprocess.run([engine, 'swift-project', image, '--store', directory / 'store',
                                '--output', before, '--budget-ms', '60000', *options], check=True,
                               timeout=90, stdout=subprocess.DEVNULL)
                proc = subprocess.run([sys.executable, '-I', '-B', ROOT / 'scripts/compare-studio-views.py',
                                       before, current], capture_output=True, timeout=30, text=True)
                if proc.returncode not in (0, 1):
                    raise ValueError(proc.stderr.strip() or 'comparison failed')
                diff = json.loads(proc.stdout)
                (directory / f'{label}.json').write_text(proc.stdout)
                changes = [c['status'] for c in diff['changes']]
                results[label] = {k: changes.count(k) for k in ('gained', 'changed', 'lost')}
                results[label]['status'] = 'failed' if proc.returncode else 'passed'
            except (OSError, ValueError, KeyError, subprocess.SubprocessError) as exc:
                results[label] = {'status': 'failed', 'error': str(exc)}
            print(f'baseline {label}  {results[label]}', file=sys.stderr, flush=True)
    return results


def verify(args):
    root, engine = args.output, args.engine
    checks = {}

    def check(name, arches, command, score, skip=None):
        if skip:
            checks[name] = {'status': 'skipped', 'reason': skip, 'architectures': list(arches)}
        else:
            checks[name] = run_check(root, name, arches, command, score)
        row = checks[name]
        detail = row.get('reason') or str(root / row['log'])
        print(f'{name} {row["status"]}  {detail}', file=sys.stderr, flush=True)

    # Each of these scripts owns its entire target matrix.
    check('accessors', ARCHES, [SWIFT / 'check_accessors.py', engine, root / 'accessors'], accessor_score)
    check('branches', ARCHES, [SWIFT / 'check_branches.py', engine, root / 'branches'], branch_score)
    check('cpp', ARCHES, [FIXTURES / 'cpp_recovery/check.py', engine, root / 'cpp'], cpp_score)
    check('cpp-vector', ARCHES, [FIXTURES / 'cpp_recovery/check_vector.py', engine, root / 'cpp-vector'],
          vector_score)
    check('storage', ARCHES, [SWIFT / 'check_storage.py', engine, root / 'storage'], storage_score)
    for arch in ARCHES:
        swift, ivars, qt = (f'{suite}-{arch}' for suite in ('swift', 'ivars', 'qt'))
        check(swift, [arch], [SWIFT / 'check.py', engine, root / swift, '--arch', arch,
                               '--rounds', str(args.rounds)], swift_score)
        fields = root / ivars
        check(ivars, [arch], [SWIFT / 'check_ivar_types.py', engine, fields, '--arch', arch], ivar_score)
        check(f'abi-{arch}', [arch], [ROOT / 'scripts/check-macho-ivars.py', fields / 'FieldBook.dylib',
                                      fields / 'Recovered', '--arch', arch], abi_score,
              None if checks[ivars]['status'] == 'passed' else f'{ivars} failed')
        check(qt, [arch], [FIXTURES / 'qt_project/check.py', engine, args.qt, root / qt, '--arch', arch],
              qt_score, None if args.qt else '--qt omitted')
    return checks


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/release/zword', help='trusted zword executable')
    parser.add_argument('--expect-version', help='required substring of the engine version, e.g. a commit prefix')
    parser.add_argument('--baseline-engine', type=Path, help='trusted previous CLI for same-input expression checks')
    parser.add_argument('--qt', type=Path, help='optional Qt 6 SDK with libexec/moc and lib/QtCore.framework')
    parser.add_argument('--output', type=Path, required=True, help='new directory under an existing private parent')
    parser.add_argument('--rounds', type=int, default=3, help='Swift project exports per variant (default 3)')
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error('--rounds must be positive')
    if args.qt:
        args.qt = args.qt.resolve()
        if not (args.qt / 'libexec/moc').is_file() or not (args.qt / 'lib/QtCore.framework').is_dir():
            parser.error('--qt must contain libexec/moc and lib/QtCore.framework')
    args.engine = args.engine.resolve()
    try:
        digest = engine_digest(args.engine)
        version = subprocess.check_output([args.engine, '--version'], text=True, timeout=15).strip()
        if not version.startswith('zword ') or (args.expect_version and args.expect_version not in version):
            parser.error(f'unexpected engine version {version!r}')
        if args.baseline_engine:
            args.baseline_engine = args.baseline_engine.resolve()
            baseline_version = subprocess.check_output([args.baseline_engine, '--version'], text=True, timeout=15).strip()
            if not baseline_version.startswith('zword '):
                parser.error(f'unexpected baseline version {baseline_version!r}')
        args.output.mkdir(mode=0o700)  # Reject existing directories and symlinks before resolving.
        args.output = args.output.resolve()
    except (OSError, subprocess.SubprocessError) as error:
        parser.error(str(error))
    checks = verify(args)
    statuses = {item['status'] for item in checks.values()}
    status = 'failed' if 'failed' in statuses else 'partial' if 'skipped' in statuses else 'passed'
    summary = {'status': status, 'engine': version, 'host': platform.machine(), 'swift_rounds': args.rounds,
               'engine_sha256': digest, 'ratios': '[observed, total]', 'checks': checks}
    if args.baseline_engine:
        diffs = compare_baseline(args.output, args.baseline_engine)
        summary['baseline'] = {'engine': baseline_version, 'projects': diffs}
        if any(row['status'] != 'passed' for row in diffs.values()):
            summary['status'] = status = 'failed'
    if engine_digest(args.engine) != digest:
        summary['status'] = status = 'failed'
        summary['error'] = 'engine executable changed during verification'
    path = args.output / 'summary.json'
    path.write_text(json.dumps(summary, indent=2) + '\n')
    print(f'{status}  {path}')
    return int(status == 'failed')


if __name__ == '__main__':
    sys.exit(main())
