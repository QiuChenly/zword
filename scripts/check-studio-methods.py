#!/usr/bin/env python3
"""Check a local Studio CLI against a successful verify-studio-fixtures.py run.

Uses only the controlled fixture inputs under that report directory. Each
address query gets a fresh store. Project-only expressions are counted
separately because the address API does not promise to reconstruct them.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys


ARCHES = ('x86_64', 'arm64')


def cases(root, arch):
    swift = root / f'swift-{arch}'
    for name in ('Pure', 'Mixed'):
        yield name, swift / name, swift / f'{name}-1'
    for name, library in (('accessors', 'Shelves.dylib'), ('branches', 'Branching.dylib')):
        case = root / name / arch
        yield name, case / library, case / 'Project'
    for version in ('13', '15'):
        case = root / 'storage' / f'{arch}-{version}'
        yield f'storage-{version}', case / 'Sample.dylib', case / 'Project'


def read_file(project, relative):
    path = (project / relative).resolve()
    if not path.is_relative_to(project.resolve()):
        raise ValueError('path outside the exported project')
    return path.read_text().rstrip()


def read_body(project, row):
    lines = read_file(project, row['body_path']).split('\n', 2)
    if len(lines) != 3 or not lines[1].startswith('// Inferred native pseudocode (') or not lines[2]:
        raise ValueError('missing native listing')
    return lines[2]


def read_source(project, row):
    text = read_file(project, row['source_path'])
    if '// Native listing: ' + row['body_path'] not in text.splitlines():
        raise ValueError('unexpected native listing reference')
    return text


def view(row):
    source = row.get('source_view', {})
    if source.get('basis') in ('swift_accessor_ir', 'swift_integer_cfg', 'swift_string_bridge_ir',
                              'swift_constant_store_ir'):
        return source
    method = row.get('method_view', {})
    if method.get('kind') in ('objc_field_access', 'objc_super_send'):
        return method
    return None


def prepare(cli, image, store, binary_id):
    result = subprocess.run([cli, 'prepare', image, '--store', store, '--budget-ms', '60000'],
                            capture_output=True, text=True, timeout=90, check=True)
    info = json.loads(result.stdout)
    if info['status'] != 'ready' or info['binary_id'] != binary_id:
        raise ValueError(f'index not ready for {image.name} or binary identity changed')


def check_method(cli, image, project, row, folder, prepared=None):
    folder.mkdir()
    expected = view(row)
    text = read_source(project, row)
    body = read_body(project, row)
    if expected is not None and expected['text'].rstrip() != text.partition('\n')[2]:
        raise ValueError('project source differs from its own index')

    def invoke(command, *args):
        proc = subprocess.run([cli, command, image, *args, '--budget-ms', '60000'],
                              capture_output=True, text=True, timeout=90)
        if proc.returncode:
            detail = (proc.stderr or proc.stdout).strip()[:512]
            raise ValueError(f'{command} failed ({proc.returncode}) {detail}')
        return proc.stdout

    if expected is not None:
        pc = row['target']
        cold = invoke('decompile', pc, '--text', '--store', folder / 'cold')
        if cold.rstrip() != expected['text'].rstrip():
            raise ValueError('first address query differs from project source')
        direct = json.loads(invoke('decompile', pc, '--detail', 'full', '--store', folder / 'cold'))
        if direct.get('method_view') != expected:
            raise ValueError('address query differs from project evidence')
        if direct.get('pseudocode', '').rstrip() != body:
            raise ValueError('address query differs from native listing')
        # Studio requests per-line evidence for the ASM comparison. Keep the
        # language-level view and all native lines on the exact same artifact.
        evidence = json.loads(invoke('decompile', pc, '--detail', 'full', '--evidence',
                                     '--max-bytes', '1048576', '--store', folder / 'cold'))
        if (evidence.get('method_view') != expected or not evidence.get('complete_text')
                or evidence['graph']['artifact_id'] != direct['graph']['artifact_id']
                or evidence['binary_id'] != direct['binary_id']
                or ''.join(line['text'] + '\n' for line in evidence['lines']).rstrip() != body):
            raise ValueError('ASM evidence lost method information or changed native listing')
        if prepared is not None:
            indexed = json.loads(invoke('decompile', pc, '--detail', 'full', '--store', prepared))
            if indexed.get('method_view') != expected:
                raise ValueError('prepared address query differs from project evidence')
    single = folder / 'single'
    invoke('swift-project', '--filter', row['owner'], '--method', row['method'],
           '--store', folder / 'export', '--output', single)
    only, = json.loads((single / 'index.json').read_text())['implementations']
    if (any(only[k] != row[k] for k in ('owner', 'method', 'target'))
            or only.get('source_view') != row.get('source_view') or view(only) != expected
            or only.get('method_view') != row.get('method_view')
            or read_source(single, only) != text or read_body(single, only) != body):
        raise ValueError('single-method export differs from project')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--engine', required=True, type=Path, help='trusted local CLI, including a signed bundle copy')
    parser.add_argument('--fixtures', required=True, type=Path, help='trusted full verification directory')
    parser.add_argument('--output', required=True, type=Path, help='new private directory')
    parser.add_argument('--prepared', action='store_true', help='also verify method evidence with a prepared index per image')
    args = parser.parse_args()
    cli, root = args.engine.resolve(), args.fixtures.resolve()
    summary = json.loads((root / 'summary.json').read_text())
    version = subprocess.check_output([cli, '--version'], text=True, timeout=15).strip()
    if summary['engine'] != version or summary['status'] != 'passed':
        parser.error('requires a passing fixture report for the same engine version')
    args.output.mkdir(mode=0o700)
    # Ad-hoc signing can change the executable after the fixture run. Keep both
    # identities and verify the CLI stays unchanged throughout this audit.
    digest = hashlib.sha256(cli.read_bytes()).hexdigest()
    report = {'engine': version, 'engine_sha256': digest, 'prepared': args.prepared,
              'fixture_engine_sha256': summary.get('engine_sha256'), 'targets': {}}
    for arch in ARCHES:
        passed = attempted = exported = total = matched = 0
        errors, project_only = [], []
        for name, image, project in cases(root, arch):
            data = json.loads((project / 'index.json').read_text())
            if data['architecture'] != arch:
                raise ValueError(f'wrong slice for {name}')
            prepared = None
            if args.prepared:
                prepared = args.output / f'{arch}-{name}-index'
                prepare(cli, image, prepared, data['binary_id'])
            for row in data['implementations']:
                total += 1
                if not row.get('source_path'):
                    continue
                exported += 1
                label = [name, row['owner'], row['method'], row['target']]
                queryable = view(row) is not None
                if not queryable:
                    project_only.append(label)
                attempted += queryable
                try:
                    check_method(cli, image, project, row, args.output / f'{arch}-{exported}', prepared)
                except (OSError, ValueError, KeyError, subprocess.SubprocessError) as exc:
                    errors.append({'method': label, 'error': str(exc)})
                else:
                    passed += queryable
                    matched += 1
        report['targets'][arch] = {'address_views': [passed, attempted], 'exports': [exported, total],
                                   'single_method_matches': [matched, exported],
                                   'project_only': project_only, 'errors': errors}
        print(arch, 'address views', passed, '/', attempted, 'single-method matches', matched, '/', exported,
              'source exports', exported, '/', total,
              'project only', len(project_only), 'errors', len(errors), flush=True)
        if errors:
            print(arch, 'first error', errors[0], file=sys.stderr)
    if hashlib.sha256(cli.read_bytes()).hexdigest() != digest:
        parser.error('engine changed during method audit')
    (args.output / 'methods.json').write_text(json.dumps(report, indent=2) + '\n')
    return int(any(not r['address_views'][1] or r['errors'] for r in report['targets'].values()))


if __name__ == '__main__':
    sys.exit(main())
