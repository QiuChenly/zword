#!/usr/bin/env python3
"""Score structural recovery against source expectations, separately from body recovery."""
import argparse
from collections import Counter
import json
from pathlib import Path
import statistics
import subprocess
import time

# Written from Models.swift, Engine.swift and Runner.swift. Include Runner even if
# WMO removes its type descriptor. Storage, field name and type must all agree.
T = 'TrailBook.'
ROW = T + 'Catalog.Row'
DRAFT = T + 'Draft.Row'
EXPECTED = {
    'Board': ('class', ['title:Swift.String', 'budget:Swift.Int', 'let step:Swift.Double',
        'delegate:weak Swift.Optional<TrailBook.Board>',
        'onChange:Swift.Optional<@Swift.MainActor @Sendable () -> ()>']),
    'Timeline': ('class', [f'cache:Swift.Dictionary<Swift.Int, {ROW}>',
        'history:Swift.Array<TrailBook.Phase>',
        'last:Swift.Optional<Swift.Result<Swift.String, TrailBook.Problem>>']),
    'Bucket': ('struct', ['let key:A', 'values:Swift.Array<B>',
        'grouped:Swift.Dictionary<A, Swift.Array<Swift.Optional<B>>>',
        'transform:Swift.Optional<(B) -> Swift.Bool>']),
    'Catalog': ('struct', ['let revision:Swift.UInt32', f'entries:Swift.Array<{ROW}>',
        f'index:Swift.Dictionary<Swift.Int, {ROW}>']),
    'Catalog.Row': ('struct', ['let id:Swift.Int', 'title:Swift.String', 'tags:Swift.Array<Swift.String>',
        'metrics:Swift.Dictionary<Swift.String, Swift.Optional<Swift.Double>>', 'note:Swift.Optional<Swift.String>']),
    'Draft': ('struct', [f'points:Swift.Array<{DRAFT}>', 'isModified:Swift.Bool']),
    'Draft.Row': ('struct', ['let position:(x: Swift.Int, y: Swift.Int)', 'selected:Swift.Bool']),
    'Canvas': ('struct', ['opacity:Swift.Float', 'scale:Swift.Double', 'extent:Swift.ClosedRange<Swift.Int>',
        'grid:Swift.Array<Swift.Array<Swift.Int>>', 'accents:Swift.Set<Swift.String>',
        f'focus:Swift.Optional<{DRAFT}>', 'center:(Swift.Double, Swift.Double)']),
    'Dashboard': ('struct', ['let board:TrailBook.Board', 'canvas:TrailBook.Canvas', 'source:TrailBook.Catalog',
        'draft:TrailBook.Draft', 'state:TrailBook.Phase', f'tree:TrailBook.Tree<{ROW}>',
        f'selected:TrailBook.Bucket<Swift.String, {ROW}>', 'display:Swift.Optional<TrailBook.Displayable>',
        'sortKey:TrailBook.Catalog.SortKey']),
    'Catalog.SortKey': ('enum', ['title:', 'date:', 'weight:']),
    'Phase': ('enum', ['loading:', 'ready:TrailBook.Catalog', 'failed:TrailBook.Problem', 'idle:']),
    'Problem': ('enum', ['missing:', 'rejected:(code: Swift.Int, reason: Swift.String)']),
    'Tree': ('enum', ['indirect item:A', 'indirect pair:(TrailBook.Tree<A>, TrailBook.Tree<A>)', 'empty:']),
    'Runner': ('enum', []),
    'Displayable': ('protocol', []),
    'RecordStore': ('protocol', []),
}


def facts(name, kind, fields):
    yield (name, kind)
    for field in fields:
        yield (name, kind, field)


def native_layouts(out):
    # Compile only our two model files with a separate layout oracle, never
    # an application under analysis or a recovered fragment.
    here = Path(__file__).resolve().parent
    oracle = out / 'layout-oracle'
    subprocess.run(['xcrun', 'swiftc', '-O', '-whole-module-optimization', '-parse-as-library',
                    '-module-name', 'TrailBook', here / 'Models.swift', here / 'Engine.swift',
                    here / 'LayoutOracle.swift', '-o', oracle], check=True)
    lines = subprocess.check_output([oracle], text=True).splitlines()
    return {name: list(map(int, values.split(','))) for name, values in (s.split() for s in lines)}


def score(root, mixed, layouts):
    data = json.loads((root / 'index.json').read_text())
    declarations = data['declarations']
    expected = dict(EXPECTED)
    if mixed:
        expected['Presenter'] = ('class', ['caption:Swift.String', f'current:Swift.Optional<{ROW}>'])
    truth = Counter(f for name, shape in expected.items() for f in facts(T + name, *shape))
    found = Counter()
    paths = set()
    by_name = {}
    for item in declarations:
        path = root / item['path']
        assert path.resolve().is_relative_to(root.resolve()) and path.is_file()
        assert item['path'].lower() not in paths
        paths.add(item['path'].lower())
        by_name[item['name']] = item
        if item['kind'].startswith('objc_'):
            continue
        fields = []
        for f in item.get('fields', []):
            storage = 'indirect ' if f['indirect_case'] else ''
            if item['kind'] != 'enum' and not f['is_var']:
                storage = 'let '
            ty = f.get('type_name', {}).get('demangled', '')
            fields.append(storage + f['name'] + ':' + ty)
        found.update(facts(item['name'], item['kind'], fields))
    hits = sum((truth & found).values())
    print('structural matches', hits, '/', sum(truth.values()), 'unexpected', sum((found - truth).values()),
          'missing', list((truth - found).elements())[:6])
    assert hits / sum(truth.values()) >= .95 and hits / max(1, sum(found.values())) >= .95
    assert not any(len(k) == 3 for k in truth - found), 'wrong or missing field'
    assert by_name[T+'Timeline']['superclass']['demangled'] == T+'Board'
    assert T+'RecordStore' in by_name[T+'Timeline']['conformances']
    assert by_name[T+'RecordStore']['associated_types'] == ['Record']
    assert by_name[T+'Catalog.Row']['path'] == 'Sources/TrailBook/Catalog/Row.swift'
    assert by_name[T+'Draft.Row']['path'] == 'Sources/TrailBook/Draft/Row.swift'
    assert by_name[T+'Tree']['generic'] and by_name[T+'Tree']['layout']['payload_cases'] == 2
    assert by_name['Timeline']['runtime_name'] == '_TtC9TrailBook8Timeline'
    timeline = (root / by_name['Timeline']['path']).read_text()
    assert '@interface Timeline : Board' in timeline and '// Runtime name: _TtC9TrailBook8Timeline' in timeline
    assert '// Superclass runtime name: _TtC9TrailBook5Board' in timeline
    board = (root / by_name['Board']['path']).read_text()
    assert '@interface Board : _SwiftObject' in board
    assert '// Superclass runtime name: _TtCs12_SwiftObject' in board
    assert by_name['Board']['display_superclass'] == '_SwiftObject'
    assert by_name[T+'Bucket']['value_layout'] is None
    for name, expected in layouts.items():
        layout = by_name[name]['value_layout']
        assert layout is not None, name
        actual = [layout['size'], layout['stride'], layout['alignment'], *layout['offsets']]
        assert actual == expected, (name, actual, expected)
    for impl in data['implementations']:
        assert (root / impl['body_path']).is_file()
        assert impl['body_path'] in (root / 'README.md').read_text()
    if mixed:
        assert by_name['TBPresenter']['swift_descriptor'] == by_name[T+'Presenter']['descriptor']
        presenter = (root / by_name['TBPresenter']['path']).read_text()
        assert 'Swift.String caption;' in presenter and 'Swift.Optional<TrailBook.Catalog.Row> current;' in presenter
        assert [(v['offset'], v['size']) for v in by_name['TBPresenter']['ivars']] == [(8, 16), (24, 56)]
        assert by_name['TBPresenter']['instance_size'] == 80
        method = next(m for m in data['implementations'] if m['method'] == 'decorate:' and m['owner'] == 'TBPresenter')
        signature = next(line for line in presenter.splitlines() if 'decorate:' in line)
        assert method['body_path'] in signature and method['body_status'] in signature
        badge = by_name['TBBadge']
        assert badge['kind'] == 'objc_class' and 'TBLabel' in badge['protocols']
        assert 'formattedTitle' in (root / badge['path']).read_text()
        assert 'decorate:' in (root / by_name['TBPresenter']['path']).read_text()
        # Apple ld can fold category implementations into the class.
        assert any('widthForScale:' in p.read_text() for p in root.glob('Headers/*/*.h'))
    print('method fragments',data['method_bodies'],'/',data['methods_attempted'])
    assert data['method_bodies'] > 0
    return data


def check_bridges(root, data, runtime, owner, field, append):
    """Require a whole Swift String transfer and the exact runtime call sequence."""
    declarations = {c['name']: c for c in data['declarations']}
    cls = declarations[runtime]
    header = (root / cls['path']).read_text()
    ivar, = (v for v in cls['ivars'] if v['name'] == field)
    assert ivar['swift_type'] == 'Swift.String' and (ivar['offset'], ivar['size']) == (8, 16)
    begin = '_swift_beginAccess'
    retain, release = '_swift_bridgeObjectRetain', '_swift_bridgeObjectRelease'
    convert = '_$sSS10FoundationE36_unconditionallyBridgeFromObjectiveCySSSo8NSStringCSgFZ'
    bridge = '_$sSS10FoundationE19_bridgeToObjectiveCSo8NSStringCyF'
    autorelease = '_objc_autoreleaseReturnValue'
    setter = 'set' + field[0].upper() + field[1:] + ':'
    for selector, operation, expression, symbols in [
            (field, 'getter', f'get {{ return self.{field} }}', [begin, retain, bridge, release, autorelease]),
            (setter, 'setter', f'set {{ self.{field} = newValue }}', [convert, begin, release]),
            (append, 'append', f'return self.{field} + arg1',
             [convert, begin, retain, '_$sSS6appendyySSF', release, bridge, release, autorelease])]:
        row, = (m for m in data['implementations'] if m['owner'] == runtime and m['method'] == selector)
        method, = (m for m in cls['methods']['instance'] if m['selector'] == selector)
        view = row['source_view']
        assert row['method_view'] == view and view['basis'] == 'swift_string_bridge_ir'
        assert view['bridge_operation'] == operation and view['signature_inferred']
        assert view['swift_owner'] == owner and view['swift_descriptor'] == declarations[owner]['descriptor']
        assert view['raw_name'] == f'-[{runtime} {selector}]' and view['raw_name'] in view['text']
        assert view['field_type'] == 'Swift.String' and view['field'] == field and view['size'] == 16
        assert view['offset'] == ivar['offset'] and int(view['offset_slot'], 16) == ivar['offset_slot']
        assert method['field_access'] == view['field_access']
        assert method['field_access']['operation'] == ('write' if operation == 'setter' else 'read')
        assert method['field_access']['instruction'] == view['instructions'][0]
        assert len(set(view['instructions'])) == (1 if data['architecture'] == 'arm64' else 2)
        assert int(view['offset_instruction'], 16) < int(view['instructions'][0], 16)
        assert [c['symbol'] for c in view['calls']] == symbols
        assert [c['symbol'] for c in view['calls'] if c.get('tail')] == ([] if operation == 'setter' else [autorelease])
        for call in view['calls']:
            provider = '/usr/lib/swift/libswiftCore.dylib'
            if call['symbol'] in (convert, bridge):
                provider = '/System/Library/Frameworks/Foundation.framework/Versions/C/Foundation'
            elif call['symbol'] == autorelease:
                provider = '/usr/lib/libobjc.A.dylib'
            assert call['provider'] == provider and call['target'] != call['instruction']
        assert expression in view['expression'] and view['text'] in (root / row['source_path']).read_text()
        assert row['source_path'] in header and row['body_path'] in header


def check_other_foundation(tool, image, out, arch):
    # On a private, never executed fixture copy change just the library name.
    # The same bridge symbols must no longer justify a Swift interpretation.
    provider = b'/System/Library/Frameworks/Foundation.framework/Versions/C/Foundation'
    original = image.read_bytes()
    assert original.count(provider) == 1
    altered = out / 'Mixed.other-foundation'
    altered.write_bytes(original.replace(provider, provider[:-1] + b'X'))
    project = out / 'Mixed-other-foundation'
    subprocess.run([tool, 'swift-project', altered, '--output', project, '--store', out / 'negative-store',
                    '--budget-ms', '60000', '--method-limit', '32'], check=True, stdout=subprocess.DEVNULL)
    data = json.loads((project / 'index.json').read_text())
    assert data['architecture'] == arch
    rows = data['implementations']
    labels = {'caption', 'setCaption:', 'decorate:'}
    affected = [r for r in rows if r['owner'] == 'TBPresenter' and r['method'] in labels]
    assert len(affected) == len(labels) and {r['method'] for r in affected} == labels
    assert all('source_path' not in r and 'source_view' not in r and r['method_view']['kind'] == 'objc_method'
               and (project / r['body_path']).is_file() for r in affected)
    assert sum(r.get('source_view', {}).get('basis') == 'swift_accessor_ir' for r in rows) == 8
    print(arch, 'wrong Foundation provider rejected', len(affected), '/', len(labels))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('output', type=Path, help='new directory for the fixture and projects')
    parser.add_argument('--arch', choices=['x86_64', 'arm64'], default='x86_64')
    parser.add_argument('--rounds', type=int, default=3)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error('at least one round is required')
    out = args.output.resolve()
    subprocess.run([Path(__file__).with_name('build.sh').resolve(), out, args.arch], check=True)
    layouts = native_layouts(out)
    assert len(layouts) == 9
    for variant in ['Pure', 'Mixed']:
        image = out / variant
        nm = subprocess.check_output(['xcrun', 'nm', '-U', image], text=True)
        assert '$s9TrailBook' not in nm and 'TrailBook' not in nm
        print(args.arch, variant, 'remaining defined symbols', len(nm.splitlines()))
        project = [args.zword.resolve(), 'swift-project', image, '--store', out / 'store', '--method-limit', '32']
        if variant == 'Mixed':
            single = out / 'Focused'
            subprocess.run(project + ['--filter', 'Presenter', '--method', 'decorate:', '--output', single],
                           check=True, capture_output=True)
            methods = json.loads((single / 'index.json').read_text())['implementations']
            assert [m['method'] for m in methods] == ['decorate:']
            header = (single / 'Headers/objc_class/TBPresenter.h').read_text()
            assert header.count('Implementations/') == 2 and methods[0]['body_path'] in header
            assert methods[0]['source_path'] in header
            assert methods[0]['source_view']['field_type'] == 'Swift.String'
            assert 'return self.caption + arg1' in (single / methods[0]['source_path']).read_text()
            view = methods[0]['source_view']
            assert view == methods[0]['method_view'] and view['basis'] == 'swift_string_bridge_ir'
            assert view['offset'] == 8 and view['size'] == 16 and view['offset_slot']
            assert view['calls'][-1]['tail'] and len(view['calls']) == 8
        else:
            single = out / 'FocusedSwift'
            subprocess.run(project + ['--filter', 'Board', '--method', 'method_13', '--output', single],
                           check=True, capture_output=True)
            methods = json.loads((single / 'index.json').read_text())['implementations']
            assert [(m['owner'], m['method']) for m in methods] == [(T+'Board', 'method_13')]
            source = (single / 'Sources/TrailBook/Board.swift').read_text()
            assert methods[0]['body_path'] in source and 'min(arg1, self.budget)' in source
            assert methods[0]['source_view']['offset'] == 32
            assert methods[0]['source_view']['field_type'] == 'Swift.Int'
            view = methods[0]['source_view']
            assert view['basis'] == 'swift_integer_cfg' and view['branch']['operation'] == 'min'
            assert view['branch']['signed'] and view['branch']['select'] != view['branch']['bound_compare']
            assert [c['symbol'] for c in view['calls']] == ['_swift_beginAccess']
        # The first address view now has the same source as an individual
        # export. The detailed JSON must still contain the full native listing.
        body = (single / methods[0]['body_path']).read_text().split('\n', 2)[2]
        direct = [args.zword.resolve(), 'decompile', image, methods[0]['target'],
                  '--store', out / f'{variant}-method-cold']
        assert subprocess.check_output(direct + ['--text'], text=True).rstrip() == view['text'].rstrip()
        detail = json.loads(subprocess.check_output(direct + ['--detail', 'full']))
        assert detail['method_view'] == view and detail['pseudocode'].rstrip() == body.rstrip()
        times = []
        baseline = None
        for i in range(args.rounds):
            root = out / f'{variant}-{i + 1}'
            start = time.perf_counter()
            subprocess.run(project + ['--output', root], stdout=subprocess.PIPE, check=True)
            times.append(time.perf_counter() - start)
            score(root, variant == 'Mixed', layouts)
            result = {p.relative_to(root): p.read_bytes() for p in root.rglob('*') if p.is_file()}
            if baseline is None:
                baseline = result
            assert baseline == result, 'project changed across identical runs'
        first = out / (variant + '-1')
        snapshot = (first / 'index.json').read_bytes()
        if variant == 'Mixed':
            check_bridges(first, json.loads(snapshot), 'TBPresenter', T+'Presenter', 'caption', 'decorate:')
            check_other_foundation(args.zword.resolve(), image, out, args.arch)
        board = (first / 'Sources/TrailBook/Board.swift').read_text()
        assert '\n    get {' not in board and '\n    set {' not in board
        rows = {m['method']: m for m in json.loads(snapshot)['implementations'] if m['owner'] == T+'Board'}
        for label, field, operation in [('getter_0', 'title', 'read'), ('setter_1', 'title', 'write'),
                                        ('getter_3', 'budget', 'read'), ('setter_4', 'budget', 'write'),
                                        ('getter_6', 'delegate', 'read'), ('setter_7', 'delegate', 'write'),
                                        ('getter_9', 'onChange', 'read'), ('setter_10', 'onChange', 'write')]:
            method = rows[label]
            view = method['source_view']
            assert view['basis'] == 'swift_accessor_ir' and view['field'] == field
            assert view.get('raw_name') is None and '// Original symbol:' not in view['text']
            assert view['field_access']['operation'] == operation and view['instructions'] and view['calls']
            assert view['expression'] in (first/method['source_path']).read_text()
            assert any(f'var {field}:' in line and method['target'] in line for line in board.splitlines())
            if field == 'onChange':
                assert view['field_type'] == 'Swift.Optional<@Swift.MainActor @Sendable () -> ()>'
                assert view['size'] == 16 and view['offset'] == 56
                arc = '_swift_retain' if operation == 'read' else '_swift_release'
                assert [call['symbol'] for call in view['calls']] == ['_swift_beginAccess', arc]
                helper = view['ownership_helper']
                assert helper['tail'] == view['calls'][-1]['instruction']
                assert int(helper['entry'], 16) < int(helper['tail'], 16) < int(helper['nil_return'], 16)
                assert helper['target'] != helper['entry'] and helper['instruction'] != helper['tail']
            else:
                assert 'ownership_helper' not in view
            if label == 'getter_0' or field == 'onChange':
                cold = subprocess.check_output([args.zword.resolve(), 'decompile', image, method['target'],
                                                '--store', out / f'{variant}-cold-{label}', '--text'], text=True)
                assert cold.rstrip() == view['text'].rstrip(), (label, cold)
            direct = json.loads(subprocess.check_output([args.zword.resolve(), 'decompile', image, method['target'],
                                                         '--store', out/'store', '--detail', 'full']))
            assert direct['method_view'] == view, (label, direct.get('method_view'), view)
            if field == 'budget':
                assert view['field_type'] == 'Swift.Int' and view['size'] == 8
                assert [c['symbol'] for c in view['calls']] == ['_swift_beginAccess']
                assert '· Int\n' in view['text']
        for label in ('modify_2', 'modify_5', 'modify_8', 'modify_11'):
            assert 'source_view' not in rows[label], label
        # Export before direct queries create any function index. Resolve names
        # independently by exact address in the original, symbol-bearing slice.
        named_image = out / f'{variant}.unstripped'
        named_root = out / f'{variant}-named'
        named_store = out / 'named-store'
        subprocess.run([args.zword.resolve(), 'swift-project', named_image, '--store', named_store,
                        '--filter', 'Board', '--output', named_root, '--method-limit', '32'],
                       check=True, stdout=subprocess.DEVNULL)
        nm = subprocess.check_output(['xcrun', 'nm', '-n', named_image], text=True)
        symbols = {}
        for line in nm.splitlines():
            parts = line.split()
            if len(parts) == 3 and parts[1] in ('t', 'T') and parts[2].startswith('_$s'):
                symbols[int(parts[0], 16)] = parts[2]
        named = [m for m in json.loads((named_root / 'index.json').read_text())['implementations']
                 if m['owner'] == T+'Board' and m.get('source_view', {}).get('basis') == 'swift_accessor_ir']
        assert len(named) == 8, named
        for method in named:
            pc = method['target']
            original = symbols[int(pc, 16)]
            view = method['source_view']
            assert view.get('raw_name') == original, (pc, original, view)
            # strip removes names from this executable without relinking the
            # code. The same proof must survive with and without those names.
            stripped = rows[method['method']]['source_view']
            assert view.get('ownership_helper') == stripped.get('ownership_helper')
            for fact in ('entry', 'field', 'field_type', 'offset', 'size', 'calls', 'instructions', 'expression', 'owner'):
                assert view[fact] == stripped[fact], (pc, fact, view[fact], stripped[fact])
            assert f'// Original symbol: {original}\n' in (named_root / method['source_path']).read_text()
            direct = json.loads(subprocess.check_output([args.zword.resolve(), 'decompile', named_image,
                                pc, '--store', named_store, '--detail', 'full']))
            assert direct['method_view'] == view, (pc, direct.get('method_view'), view)
        for label in ('getter_0', 'getter_9', 'setter_10'):
            single = out / f'{variant}-named-single-{label}'
            example, = (m for m in named if m['method'] == label)
            subprocess.run([args.zword.resolve(), 'swift-project', named_image, '--store', out / f'single-{label}',
                            '--filter', 'Board', '--method', label, '--output', single],
                           check=True, stdout=subprocess.DEVNULL)
            only, = json.loads((single / 'index.json').read_text())['implementations']
            assert only['source_view'] == example['source_view']
            text = subprocess.check_output([args.zword.resolve(), 'decompile', named_image, only['target'],
                                            '--store', out / f'{variant}-named-cold-{label}', '--text'], text=True)
            assert text.rstrip() == only['source_view']['text'].rstrip()
        again = subprocess.run(project + ['--output', first], capture_output=True)
        assert again.returncode != 0 and snapshot == (first / 'index.json').read_bytes()
        cmd = [args.zword.resolve(), 'metadata', image, '--store', out / 'store', '--kind', 'swift_type', '--name']
        collision = json.loads(subprocess.check_output(cmd + ['Row']))
        assert collision['status'] == 'ambiguous' and collision['total'] == 2
        for row in collision['candidates']:
            chosen = json.loads(subprocess.check_output(cmd + [row['descriptor']]))
            assert chosen['type']['qualified_name'] == row['name']
        print('first seconds', round(times[0], 3), 'repeat median seconds',
              round(statistics.median(times[1:]), 3) if len(times) > 1 else 'n/a')


if __name__ == '__main__':
    main()
