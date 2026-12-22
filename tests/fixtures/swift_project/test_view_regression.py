"""Small source-independent checks for the Studio regression reports."""
import copy
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parents[3] / 'scripts'
COMPARE = SCRIPTS / 'compare-studio-views.py'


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

    def test_incomplete_and_mismatched_behavior_cannot_pass(self):
        check = runpy.run_path(str(SCRIPTS / 'verify-studio-fixtures.py'))['integer_behavior']
        path = self.before / 'behavior.json'
        for scores in ({'a': [2320, 2320]}, {'a': [2320, 2320], 'b': [2127, 2320]},
                       {'a': [2320, 2320], 'c': [2320, 2320]}):
            path.write_text(json.dumps({'methods': scores, 'first_error': {},
                                        'calls': list(map(sum, zip(*scores.values())))}))
            with self.assertRaises(ValueError):
                check(path, {'a', 'b'}, 3)


if __name__ == '__main__':
    unittest.main()
