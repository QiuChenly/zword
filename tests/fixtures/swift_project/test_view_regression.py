"""Small source-independent checks for the Studio regression reports."""
import copy
import hashlib
import json
from pathlib import Path
import runpy
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parents[3] / 'scripts'
COMPARE = SCRIPTS / 'compare-studio-views.py'
VERIFY = runpy.run_path(str(SCRIPTS / 'verify-studio-fixtures.py'))


class RegressionTest(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.before, self.after = (Path(work.name) / key for key in ('first', 'second'))
        self.rows = {'binary_id': 'demo', 'architecture': 'arm64',
                     'methods_attempted': 3, 'method_bodies': 3,
                     'declarations': [{'kind': 'objc_class', 'descriptor': '0x100', 'name': 'Demo',
                                       'methods': {'instance': [{'selector': name, 'imp': i}
                                                                for i, name in enumerate('abc')]}}],
                     'implementations': [{'owner': 'Demo', 'method': name, 'target': hex(i)}
                                         for i, name in enumerate('abc')]}
        self.write(self.before, self.rows, 'a')

    def write(self, path, template, expressions):
        path.mkdir(exist_ok=True)
        data = copy.deepcopy(template)
        for row in data['implementations']:
            if row['method'] in expressions:
                body = f"return self->{row['method']};"
                row['source_path'] = row['method'] + '.m'
                row['method_view'] = {'text': body, 'kind': 'objc_field_access'}
                (path / row['source_path']).write_text(body)
        (path / 'index.json').write_text(json.dumps(data))

    def compare(self, status):
        result = subprocess.run([sys.executable, '-I', COMPARE, self.before, self.after],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, status, result.stderr)
        return json.loads(result.stdout) if result.stdout else None

    def test_prepared_query_needs_the_same_binary_and_evidence(self):
        audit = runpy.run_path(str(SCRIPTS / 'check-studio-methods.py'))
        image = self.before / 'Mixed'
        index = self.before / 'prepared'
        for state, identity in [('preparing', 'demo'), ('ready', 'another')]:
            with patch('subprocess.run') as run:
                run.return_value.stdout = json.dumps({'status': state, 'binary_id': identity})
                with self.assertRaisesRegex(ValueError, 'index not ready'):
                    audit['prepare']('tool', image, index, 'demo')
        row = {'target': '0x100', 'body_path': 'test.c', 'source_path': 'test.swift',
               'source_view': {'basis': 'swift_integer_cfg', 'text': 'display'}}
        (self.before / 'test.c').write_text('// method\n// Inferred native pseudocode (partial)\nraw')
        (self.before / 'test.swift').write_text('// Native listing: test.c\ndisplay')
        detail = {'method_view': row['source_view'], 'pseudocode': 'raw', 'binary_id': 'demo',
                  'graph': {'artifact_id': 'graph'}}
        evidence = dict(detail, complete_text=True, lines=[{'text': 'raw'}])
        del evidence['pseudocode']
        for pos, key, wrong, message in [
                (0, 'pseudocode', 'wrong', 'native listing'),
                (1, 'lines', [{'text': 'wrong'}], 'ASM evidence'),
                (1, 'graph', {'artifact_id': 'stale'}, 'ASM evidence'),
                (1, 'binary_id', 'other', 'ASM evidence'),
                (1, 'method_view', None, 'ASM evidence'),
                (2, 'method_view', 'wrong', 'prepared address')]:
            with self.subTest(position=pos, key=key), patch('subprocess.run') as run:
                views = [copy.deepcopy(d) for d in (detail, evidence, detail)]
                views[pos][key] = wrong
                run.side_effect = [subprocess.CompletedProcess([], 0, text) for text in
                                   ['display', *(json.dumps(d) for d in views)]]
                with self.assertRaisesRegex(ValueError, message):
                    audit['check_method']('tool', image, self.before, row, self.before / f'{pos}-{key}', index)

    def test_swift_oracle_checks_the_guard_and_order_of_operands(self):
        swift = runpy.run_path(str(Path(__file__).with_name('check_swift_behavior.py')))
        evaluate = swift['evaluate']
        vectors = swift['vectors']()
        bound = 'func method_3(_ arg1: Int) -> Int { if arg1 < 0 { return 0 } return min(arg1, self.limit) }'
        func = evaluate(bound, 'limit', 'bound')
        self.assertEqual(func(-3, 0), -3)
        self.assertEqual(func(0, -1), 0)
        for mutation in [bound.replace('min', 'max'), bound.replace('<', '<=')]:
            other = evaluate(mutation, 'limit', 'bound')
            self.assertTrue(any(other(*pair) != func(*pair) for pair in vectors['integers']))
        text = 'func join(_ arg1: String) -> String { return self.prefix + arg1 }'
        join = evaluate(text, 'prefix', 'append')
        self.assertEqual(join('x\x00', '中'), 'x\x00中')
        for expr in ['arg1 + self.prefix', 'self.prefix + self.prefix']:
            other = evaluate(text.replace('self.prefix + arg1', expr), 'prefix', 'append')
            self.assertTrue(any(other(*pair) != join(*pair) for pair in vectors['strings']))
        for bad in [text + ' extra', text.replace('prefix', 'title'), text.replace('arg1 }', 'other() }')]:
            with self.assertRaises(ValueError):
                evaluate(bad, 'prefix', 'append')

    def test_loss_survives_net_gain(self):
        self.write(self.after, self.rows, 'bc')
        report = self.compare(1)
        self.assertEqual([item['status'] for item in report['changes']], ['lost', 'gained', 'gained'])

    def test_inconsistent_file_and_scope_are_rejected(self):
        self.write(self.after, self.rows, 'a')
        self.assertEqual(self.compare(0)['changes'], [])
        (self.after / 'a.m').write_text('return 42;')
        self.compare(2)
        other = copy.deepcopy(self.rows)
        other['declarations'].append({'descriptor': '0x200', 'kind': 'struct', 'name': 'Empty'})
        self.write(self.after, other, 'a')
        self.compare(2)
        self.write(self.after, dict(self.rows, architecture='x86_64'), 'a')
        self.compare(2)

    def test_swift_sources_keep_skipped_rows_and_legacy_views(self):
        views = [{'basis': 'swift_accessor_ir'}, {'basis': 'swift_integer_cfg'},
                 {'basis': 'objc_offset_slot_and_string_bridge'}, {'expression': 'old view'},
                 {'basis': 'swift_string_bridge_ir'}]
        views.extend({'basis': 'swift_string_bridge_ir', 'bridge_operation': op}
                     for op in ('getter', 'setter', 'append', 'append'))
        bodies = [{'body_status': 'partial', 'source_path': f'{i}.swift', 'source_view': view,
                   'method_view': view} for i, view in enumerate(views)]
        bodies.append({'body_status': 'complete', 'source_path': 'objc.m',
                       'method_view': {'kind': 'objc_field_access', 'bridge_operation': 'getter'}})
        data = {'declarations': [{'methods': [{}] * 4}, {'methods': {'instance': [{}] * 7, 'class': [{}]}}],
                'implementations': bodies, 'method_bodies': 10, 'methods_attempted': 11}
        result = VERIFY['swift_methods'](data)
        self.assertEqual(result['all_expression_rows'], [10, 12])
        self.assertEqual(result['expressions_per_row'], [9, 12])
        self.assertEqual(result['swift_ir_accessors_per_row'], [1, 12])
        self.assertEqual(result['objc_ir_expressions_per_row'], [1, 12])
        self.assertEqual(result['swift_basis_per_row'], {
            'swift_accessor_ir': [1, 12], 'swift_integer_cfg': [1, 12], 'swift_string_bridge_ir': [5, 12],
            'objc_offset_slot_and_string_bridge': [1, 12], 'unspecified': [1, 12]})
        self.assertEqual(result['swift_bridge_operations_per_row'], {
            'getter': [1, 12], 'setter': [1, 12], 'append': [2, 12], 'unspecified': [1, 12]})

    def test_legacy_expression_to_ir_is_a_change(self):
        row = self.rows['implementations'][0]
        row['source_path'] = 'a.swift'
        legacy = {'basis': 'objc_offset_slot_and_string_bridge', 'expression': 'self.name + arg1'}
        current = {'basis': 'swift_string_bridge_ir', 'bridge_operation': 'append', 'text': 'return self.name + arg1'}
        for folder, view in ((self.before, legacy), (self.after, current)):
            row['source_view'] = view
            self.write(folder, self.rows, '')
            (folder / row['source_path']).write_text(current['text'])
        self.assertEqual([item['status'] for item in self.compare(0)['changes']], ['changed'])

    def write_composite(self, folder, deployment):
        folder.mkdir(exist_ok=True)
        image = bytearray(256) + b'/usr/lib/swift/libswiftSynchronization.dylib'
        image[0] = deployment
        fields, rejected = [], []
        for i, (name, inner) in enumerate([
                ('empty', '()'), ('pair', '(left: Swift.Int, right: Swift.Int)'),
                ('target', 'Swift.Optional<__C.NSObject & RecordShapes.Marker>'),
                ('collection', 'Swift.Array<(Swift.Int, Swift.String)>')]):
            function, record, ref = 16 + 8 * i, 64 + 8 * i, 128 + 16 * i
            proof = {'function': function, 'helper': 8, 'length': 2, 'type_ref': ref}
            if deployment == 13:
                proof['constructor'] = 'Synchronization.Mutex'
            if deployment == 13 and name == 'empty':
                proof['metadata_offset'] = 8
            else:
                proof['record'] = record
                struct.pack_into('<iI', image, record, ref - record, 2)
            mangled = '\\x09{' + hex(function) + '}'
            ty = {'mangled': mangled, 'state': 'swift', 'accessor': proof,
                  'demangled': f'Synchronization.Mutex<{inner}>'}
            fields.append({'name': name, 'is_var': False, 'type_name': ty})
            partial = {'mangled': mangled, 'state': 'swift_partial'}
            rejected.append({'name': name, 'is_var': False, 'type_name': partial})
        (folder / 'Sample.dylib').write_bytes(image)
        altered = image.replace(b'Sync', b'Fake')
        for project, rows, raw in [('Project', fields, image), ('OtherProvider', rejected, altered)]:
            cls = {'name': 'RecordShapes.CompositeStorage', 'kind': 'class', 'fields': rows}
            data = {'architecture': 'arm64', 'declarations': [cls], 'binary_id': hashlib.sha256(raw).hexdigest(),
                    'methods_attempted': 0, 'implementations': []}
            (folder / project).mkdir()
            (folder / project / 'index.json').write_text(json.dumps(data))

    def test_composite_storage_requires_exact_types_evidence_and_fallback(self):
        check = runpy.run_path(str(Path(__file__).with_name('check_storage.py')))['composite_counts']
        self.write_composite(self.before, 13)
        self.assertEqual(check(self.before, 'arm64', 13), ([4, 4], [4, 4]))
        for arch, version in [('x86_64', 13), ('arm64', 15)]:
            with self.assertRaises(ValueError):
                check(self.before, arch, version)
        for project in ('Project', 'OtherProvider'):
            path = self.before / project / 'index.json'
            original = path.read_text()
            data = json.loads(original)
            empty, pair, target, collection = data['declarations'][0]['fields']
            cases = [(data, 'binary_id', 'wrong'), (pair, 'name', 'empty'), (target, 'is_var', True),
                     (collection['type_name'], 'mangled', 'wrong'),
                     (data, 'methods_attempted', 1), (data, 'methods_attempted', False), (data, 'methods_attempted', None),
                     (data, 'implementations', [{}]), (data, 'implementations', {}), (data, 'implementations', None)]
            if project == 'Project':
                imported = empty['type_name']['accessor']
                proof = pair['type_name']['accessor']
                cases.extend((imported, key, None) for key in
                             ('metadata_offset', 'length', 'type_ref', 'function', 'helper', 'constructor'))
                cases.extend([(empty['type_name'], 'state', 'swift_partial'),
                              (imported, 'metadata_offset', 0), (imported, 'record', 64),
                              (imported, 'length', 3), (proof, 'metadata_offset', 8),
                              (pair['type_name'], 'demangled', 'Synchronization.Mutex<(Swift.Int, Swift.Int)>'),
                              (proof, 'helper', proof['function']), (proof, 'constructor', 'Other.Mutex'),
                              (proof, 'type_ref', proof['type_ref'] + 1), (proof, 'record', 0)])
            else:
                cases.extend([(empty['type_name'], 'state', 'swift'), (pair['type_name'], 'accessor', {}),
                              (target['type_name'], 'demangled', 'stale')])
            for obj, key, wrong in cases:
                saved = obj.copy()
                if wrong is None:
                    del obj[key]
                else:
                    obj[key] = wrong
                path.write_text(json.dumps(data))
                with self.subTest(project=project, key=key, wrong=wrong), self.assertRaises(ValueError):
                    check(self.before, 'arm64', 13)
                obj.clear()
                obj.update(saved)
            path.write_text(original)

    def test_storage_callback_links_are_separate_and_rechecked(self):
        root = self.before
        log = 'arm64 unexpected provider rejected 3 / 3\narm64 callback access links 4 / 4\n'
        for deployment in ('13', '15'):
            log += f'arm64-{deployment} mutex 3 / 3, storage 3 / 3, expressions 0 / 0\n'
            log += f'arm64-{deployment} composite mutex 4 / 4, wrong provider rejected 4 / 4\n'
            folder = root / f'arm64-{deployment}' / 'Project'
            folder.mkdir(parents=True)
            self.write_composite(folder.parent / 'Composite', int(deployment))
            sample = {'architecture': 'arm64', 'declarations': [{'methods': [{}]}],
                      'implementations': [], 'method_bodies': 0, 'methods_attempted': 0}
            (folder / 'index.json').write_text(json.dumps(sample))
        project = root / 'arm64-callbacks' / 'Project'
        project.mkdir(parents=True)
        methods = [{'selector': 'readNotify', 'imp': 1, 'property': 'notification', 'backing_ivar': 'notify'},
                   {'selector': 'writeNotify:', 'imp': 2, 'property': 'notification', 'backing_ivar': 'notify'},
                   {'selector': 'readRetain', 'imp': 3}, {'selector': 'writeRetain:', 'imp': 4},
                   {'selector': 'channels', 'imp': 5}]
        member = {'name': 'retain', 'getter': 3, 'setter': 4}
        packet = {'name': 'StoragePacket', 'methods': {'instance': methods},
                  'ivars': [{'name': 'notify'}, {'name': 'header', 'storage': {'members': [member]}}]}
        data = {'architecture': 'arm64', 'declarations': [packet]}
        path = project / 'index.json'
        path.write_text(json.dumps(data))
        score = VERIFY['storage_score']
        result = score(root, 'arm64', log)
        self.assertEqual(result['callbacks'], {
            'access_links': [4, 4], 'read_links': [2, 2], 'write_links': [2, 2],
            'notify_property_bindings': [2, 2], 'header_retain_accessors': [2, 2]})
        for version in ('13', '15'):
            self.assertEqual(result[version]['methods']['attempted_per_row'], [0, 1])
            self.assertEqual(result[version]['mutex_types'], [3, 3])
            self.assertEqual(result[version]['composite'], {'mutex_types': [4, 4], 'wrong_provider_rejected': [4, 4]})
        for prefix in ('callback access links', 'composite mutex', 'wrong provider rejected'):
            with self.subTest(prefix=prefix), self.assertRaises(ValueError):
                score(root, 'arm64', log.replace(f'{prefix} 4 / 4', f'{prefix} 4 / 5'))
        with self.assertRaises(ValueError):
            score(root, 'arm64', log.replace('arm64-13 composite', 'x86_64-13 composite'))
        for item, key, wrong in ((member, 'getter', 4), (member, 'setter', 3), (methods[0], 'backing_ivar', 'other'),
                                 (methods[1], 'property', 'other'), (data, 'architecture', 'x86_64')):
            original = item[key]
            item[key] = wrong
            path.write_text(json.dumps(data))
            with self.subTest(key=key), self.assertRaises(ValueError):
                score(root, 'arm64', log)
            item[key] = original

    def test_qt_cases_and_shared_edges_do_not_supply_method_bodies(self):
        root = self.before
        log = 'moc records verified: 1 classes, 5 methods, 0 properties, 0 enum'
        methods = []
        for i, relation in enumerate(('direct_call', 'direct_call', 'tail_jump', 'branch_only', None)):
            row = {'local_index': i, 'kind': 'signal' if i < 2 else 'slot', 'code_kind': 'dispatcher',
                   'target': '0x100', 'body_path': 'dispatcher.cpp'}
            if relation:
                evidence = ['invoke_meta_method', 'case_branch', 'function_starts', 'relative_jump_table']
                if i == 0:
                    evidence.append('case_branch')  # One row can only contribute once per tag.
                invoke = {'case_pc': hex(0x110 + i * 8), 'relation': relation, 'evidence': evidence}
                if relation != 'branch_only':
                    invoke.update(call_pc=hex(0x114 + i * 8), call_target='0x300' if i < 2 else '0x400')
                    evidence.append('direct_call_target')
                row['invoke'] = invoke
            methods.append(row)
        data = {'architecture': 'x86_64', 'declarations': [{'methods': methods}]}
        named = copy.deepcopy(data)
        rows = named['declarations'][0]['methods']
        rows[2].update(code_kind='method', target='0x400', body_path='slot.cpp')
        rows[3].update(code_kind='method', target='0x500')
        del rows[3]['body_path']
        for name, project in (('Recovered', data), ('Named', named)):
            (root / name).mkdir()
            (root / name / 'index.json').write_text(json.dumps(project))
        behavior = {'methods_compared': [1, 5], 'methods_matching': [1, 5]}
        counts = {'architecture': 'x86_64', 'named_methods': [2, 5], 'host_behavior': behavior}
        path = root / 'behavior.json'
        path.write_text(json.dumps(counts))
        score = VERIFY['qt_score']
        result = score(root, 'x86_64', log)
        stripped = result['stripped']
        self.assertEqual(stripped['shared_dispatchers'], 1)
        self.assertEqual(stripped['direct_methods'], [0, 5])
        self.assertEqual(stripped['invoke_cases'], [4, 5])
        self.assertEqual(stripped['invoke_relations'], {
            'direct_call': [2, 5], 'tail_jump': [1, 5], 'branch_only': [1, 5]})
        self.assertEqual(stripped['invoke_evidence']['case_branch'], [4, 5])
        self.assertEqual(stripped['invoke_evidence']['relative_jump_table'], [4, 5])
        self.assertEqual(stripped['invoke_evidence']['direct_call_target'], [3, 5])
        self.assertEqual(stripped['invoke_transfers'], [3, 5])
        self.assertEqual(stripped['signal_transfers'], [2, 2])
        self.assertEqual(stripped['non_signal_transfers'], [1, 3])
        self.assertEqual(result['symbol_bearing']['method_targets'], [2, 5])
        self.assertEqual(result['symbol_bearing']['direct_methods'], [1, 5])
        self.assertEqual(result['symbol_bearing_host_behavior'], behavior)
        path.write_text(json.dumps(dict(counts, named_methods=[1, 5])))
        with self.assertRaises(ValueError):
            score(root, 'x86_64', log)
        rows[2]['target'] = '0x0100'
        with self.assertRaises(ValueError):
            VERIFY['qt_methods'](named, 5)
        for n, key in ((2, 'call_target'), (0, 'call_pc'), (3, 'case_pc')):
            broken = copy.deepcopy(data)
            del broken['declarations'][0]['methods'][n]['invoke'][key]
            with self.subTest(key=key), self.assertRaises(ValueError):
                VERIFY['qt_methods'](broken, 5)

    def test_qt_forwarding_rejects_shared_targets_or_partial_results(self):
        row = {'kind': 'invokable', 'code_kind': 'method', 'target': '0x400', 'target_basis': 'moc_forwarder',
               'arguments': [{'ty': 'int'}], 'result': 'int', 'body_path': 'one.cpp',
               'forwarding': {'arguments': [{'slot': 1, 'transfer': 'value32', 'instruction': '0x120'}],
                              'result_store': '0x138'},
               'invoke': {'case_pc': '0x118', 'call_pc': '0x124', 'call_target': '0x400', 'relation': 'direct_call',
                          'evidence': ['invoke_meta_method', 'case_branch', 'function_starts', 'direct_call_target']}}
        def count(*rows):
            return VERIFY['qt_methods']({'declarations': [{'methods': rows}]}, len(rows))
        self.assertEqual(count(row)['inferred_forwarders'], [1, 1])
        with self.assertRaises(ValueError):
            count(row, row)
        for bad in [dict(row, kind='signal'), dict(row, target='0x404'), dict(row, arguments=[]),
                    dict(row, forwarding={'arguments': row['forwarding']['arguments']})]:
            with self.assertRaises(ValueError):
                count(bad)

    def test_release_gate_checks_executable_architectures_and_baseline(self):
        engine = self.before / 'sample'
        engine.write_bytes(b'first build')
        arches = ('arm64', 'x86_64')
        checks = {name: {'status': 'passed', 'targets': {arch: {'ok': True} for arch in arches}}
                  for name in ('accessors', 'branches', 'storage', 'cpp', 'cpp-vector', 'constant-stores')}
        for arch, hits, refs in [('arm64', 11, 4), ('x86_64', 7, 2)]:
            checks['constant-stores']['targets'][arch] = {
                'static_writes': [hits, 11], 'side_effect_fallbacks': [3, 3],
                'address_views': [14, 14], 'provider_fallbacks': [refs, refs]}
        checks.update({f'{name}-{arch}': {'status': 'passed', 'targets': {arch: {'ok': True}}}
                       for name in ('swift', 'ivars', 'abi', 'qt') for arch in arches})
        report = {'engine': 'version', 'engine_sha256': VERIFY['engine_digest'](engine),
                  'status': 'passed', 'checks': checks}
        validate = VERIFY['validate_report']
        targets = checks['storage']['targets']
        for arch in arches:
            for version in ('13', '15'):
                targets[arch][version] = {'mutex_types': [3, 3], 'storage': [3, 3]}
        with self.assertRaisesRegex(ValueError, 'composite'):
            validate(report, 'version', engine)  # Legacy reports have no composite coverage.
        for arch in arches:
            for version in ('13', '15'):
                targets[arch][version]['composite'] = {'mutex_types': [4, 4], 'wrong_provider_rejected': [4, 4]}
        validate(report, 'version', engine)
        for arch in arches:
            for version in ('13', '15'):
                for key, wrong in [('mutex_types', [3, 4]), ('wrong_provider_rejected', [3, 3])]:
                    incomplete = copy.deepcopy(report)
                    incomplete['checks']['storage']['targets'][arch][version]['composite'][key] = wrong
                    with self.subTest(arch=arch, version=version, key=key):
                        with self.assertRaisesRegex(ValueError, 'composite'):
                            validate(incomplete, 'version', engine)
        for key in ('static_writes', 'address_views', 'side_effect_fallbacks', 'provider_fallbacks'):
            incomplete = copy.deepcopy(report)
            incomplete['checks']['constant-stores']['targets']['arm64'][key][0] -= 1
            with self.assertRaisesRegex(ValueError, 'constant store'):
                validate(incomplete, 'version', engine)
        for missing in ('cpp-vector', 'qt-arm64', 'constant-stores'):
            incomplete = copy.deepcopy(report)
            del incomplete['checks'][missing]
            with self.assertRaises(ValueError):
                validate(incomplete, 'version', engine)
        incomplete = copy.deepcopy(report)
        del incomplete['checks']['storage']['targets']['x86_64']
        with self.assertRaises(ValueError):
            validate(incomplete, 'version', engine)
        with self.assertRaises(ValueError):
            validate(dict(report, baseline={'projects': {}}), 'version', engine)
        engine.write_bytes(b'second build')
        with self.assertRaises(ValueError):
            validate(report, 'version', engine)

    def test_common_addition_is_not_an_addition_on_one_arm(self):
        checker = runpy.run_path(str(Path(__file__).with_name('check_branches.py')))
        parse, interpret = checker['parse'], checker['interpret']
        condition = 'arg1 > arg2 ? self->_fee : self->_balance'
        args = [11, 5, 7, 3]
        self.assertEqual(interpret(parse(f'return ({condition}) + arg1;'), args), 18)
        self.assertEqual(interpret(parse(f'return {condition} + arg1;'), args), 11)

    def test_incomplete_and_mismatched_behavior_cannot_pass(self):
        check = VERIFY['integer_behavior']
        path = self.before / 'behavior.json'
        for scores in ({'a': [2320, 2320]}, {'a': [2320, 2320], 'b': [2127, 2320]},
                       {'a': [2320, 2320], 'c': [2320, 2320]}):
            path.write_text(json.dumps({'methods': scores, 'first_error': {},
                                        'calls': list(map(sum, zip(*scores.values())))}))
            with self.assertRaises(ValueError):
                check(path, {'a', 'b'}, 3)


if __name__ == '__main__':
    unittest.main()
