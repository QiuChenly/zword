"""Offline regression cases. Run with python3 -B tests/fixtures/studio_assets/test_studio_assets.py."""
from contextlib import redirect_stdout
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).resolve().parents[3] / 'scripts/studio-assets.py'
spec = importlib.util.spec_from_file_location('studio_assets', SCRIPT)
assets = importlib.util.module_from_spec(spec)
spec.loader.exec_module(assets)


def put(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding='utf-8')
    return path


class StudioAssets(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.home = self.root / 'home'
        self.cache = self.home / 'TypePacks'
        self.sdk = self.root / 'MacOSX15.sdk'
        self.headers = self.sdk / 'usr/include'
        self.copy = self.home / 'Assets/SDKs/Apple' / self.sdk.name / 'usr/include'
        for name in ('check_output', 'run'):
            guard = patch.object(subprocess, name, side_effect=AssertionError('unexpected external command'))
            self.addCleanup(guard.stop)
            setattr(self, 'mock_' + name, guard.start())

    def cli(self, *args):
        argv = [str(SCRIPT), '--home', str(self.home), *map(str, args)]
        with patch.object(sys, 'argv', argv), redirect_stdout(io.StringIO()):
            assets.main()
        return self.cache / (self.cache / 'current').read_text()

    def rows(self, index):
        records = []
        for file in index.glob('*.jsonl'):
            for line in file.read_text(encoding='utf-8').splitlines():
                record = json.loads(line)
                self.assertTrue(line.startswith('{"name":"' + record['name'] + '",'))
                self.assertEqual(file.stem, assets.bucket(record['name']))
                records.append(record)
        return records

    def test_refresh_same_timestamp_rename_and_legacy_files(self):
        put(self.copy / 'Legacy.h', 'typedef int Legacy;')
        kept = put(self.headers / 'New.h', 'typedef int First;')
        removed = put(self.headers / 'Gone.h', 'typedef int Old;')
        edited = put(self.headers / 'Edited.h', 'typedef int Edit;')
        initial = self.cli('--sdk', self.sdk)
        stamp = kept.stat().st_mtime_ns
        put(kept, 'typedef int Other;')
        os.utime(kept, ns=(stamp, stamp))
        removed.rename(self.headers / 'Renamed.h')
        edited.unlink()
        put(self.copy / 'Edited.h', 'typedef int LocalEdit;')
        updated = self.cli('--sdk', self.sdk)
        self.assertNotEqual(initial, updated)
        self.assertTrue(initial.exists())
        self.assertFalse((self.copy / 'Gone.h').exists())
        rows = {row['name']: row['origin'] for row in self.rows(updated)}
        self.assertEqual(set(rows), {'Legacy', 'LocalEdit', 'Other', 'Old'})
        self.assertTrue(rows['Old'].endswith('/Renamed.h:1'))
        self.assertEqual(updated, self.cli('--rebuild'))
        self.assertEqual(updated, self.cli('--sdk', self.sdk))
        self.assertEqual(len(list(self.cache.glob('docs-*'))), 2)

    def test_versions_and_modules_remain_distinct(self):
        qt = self.root / 'Qt'
        put(qt / 'modules/Core.json', '{"version":"6.8.1"}')
        put(qt / 'include/QtCore/core.h', 'class Q_CORE_EXPORT Thing final {\n')
        put(qt / 'doc/README', 'typedef int Fake;')
        put(self.headers / 'types.h', 'typedef int Count;\ntypedef int Count;')
        second = self.root / 'MacOSX16.sdk'
        put(second / 'usr/include/types.h', 'typedef int Count;')
        self.cli('--sdk', self.sdk, '--qt', qt)
        put(qt / 'modules/Core.json', '{"version":"6.9.1"}')
        index = self.cli('--sdk', second, '--qt', qt)
        rows = self.rows(index)
        self.assertEqual(len(rows), 4)
        self.assertEqual({r['pack_id'] for r in rows if r['name'] == 'Count'},
                         {'SDKs/Apple/MacOSX15.sdk', 'SDKs/Apple/MacOSX16.sdk'})
        self.assertEqual({r['pack_id'] for r in rows if r['module'] == 'QtCore'},
                         {'Libraries/Qt/6.8.1/macos', 'Libraries/Qt/6.9.1/macos'})
        manifest = json.loads((index / 'manifest.json').read_text())
        self.assertEqual(manifest['declarations'], 4)
        self.assertEqual(manifest['packs']['Libraries/Qt/6.9.1/macos'], ['QtCore'])

    def test_versioned_sdk_symlink_never_merges_two_xcode_releases(self):
        physical = self.root / 'MacOSX.sdk'
        settings = put(physical / 'SDKSettings.json', '{"Version":"15.1"}')
        header = put(physical / 'usr/include/types.h', 'typedef int Count;')
        alias = self.root / 'MacOSX15.1.sdk'
        alias.symlink_to(physical, target_is_directory=True)
        legacy = self.home / 'Assets/SDKs/Apple/MacOSX.sdk'
        put(legacy / 'SDKSettings.json', settings.read_text())
        original = put(legacy / 'usr/include/types.h', header.read_text())
        initial = self.cli('--sdk', alias)
        self.assertEqual([r['pack_id'] for r in self.rows(initial)], ['SDKs/Apple/MacOSX15.1.sdk'])
        self.assertEqual(initial, self.cli('--rebuild'))
        put(settings, '{"Version":"16.0"}')
        next_index = self.cli('--sdk', physical)
        self.assertEqual({r['pack_id'] for r in self.rows(next_index)},
                         {'SDKs/Apple/MacOSX15.1.sdk', 'SDKs/Apple/MacOSX16.0.sdk'})
        self.assertEqual(original.read_text(), header.read_text())
        put(original, 'typedef int LocalEdit;')
        self.assertIn('LocalEdit', [r['name'] for r in self.rows(self.cli('--rebuild'))])

    def test_unknown_sdk_version_cannot_overwrite_a_previous_pack(self):
        sdk = self.root / 'MacOSX.sdk'
        put(sdk / 'usr/include/types.h', 'typedef int Count;')
        for contents in ['{}', '{"Version":"../old"}']:
            put(sdk / 'SDKSettings.json', contents)
            with self.assertRaisesRegex(ValueError, 'SDK version'):
                self.cli('--sdk', sdk)
        self.assertFalse(self.home.exists())

    def test_shared_qt_headers_are_owned_per_source(self):
        one, two = self.root / 'one', self.root / 'two'
        shared = Path('include/QtCore/shared.h')
        for prefix in (one, two):
            put(prefix / 'modules/Core.json', '{"version":"6.8.1"}')
            put(prefix / shared, 'typedef int Shared;')
            put(prefix / 'include/QtCore' / (prefix.name + '.h'), 'typedef int Remains;')
        self.cli('--no-sdk', '--qt', one, '--qt', two)
        (one / shared).unlink()
        rows = self.rows(self.cli('--no-sdk', '--qt', one))
        self.assertIn('Shared', {r['name'] for r in rows})
        (two / shared).unlink()
        rows = self.rows(self.cli('--no-sdk', '--qt', two))
        self.assertEqual({r['name'] for r in rows}, {'Remains'})

    def test_declaration_names_and_line_numbers(self):
        put(self.headers / 'types.h', '''// a declaration
typedef NS_ENUM(int, State) {
typedef CF_OPTIONS(unsigned, Flags) {
typedef void (*Callback)(int);
typedef void (^Handler)(int);
typedef char *Label;
struct Value field;
struct Value *make_value(void);
class Q_CORE_EXPORT Example final {
enum struct Phase : int {
struct Small { int a; };
class Simple {};
struct Forward;
extern int value API_AVAILABLE(macos(13.0));
extern long value __attribute__((deprecated));
''')
        put(self.sdk / 'System/Outer.framework/Frameworks/Inner.framework/Headers/Thing.h', '@interface Thing : NSObject\n')
        rows = {row['name']: row for row in self.rows(self.cli('--sdk', self.sdk))}
        self.assertEqual(set(rows), {'State', 'Flags', 'Callback', 'Handler', 'Label', 'make_value',
                                     'Example', 'Phase', 'Thing', 'Small', 'Simple'})
        self.assertEqual(rows['Thing']['module'], 'Inner')
        self.assertEqual(rows['State']['doc'], 'a declaration')
        self.assertTrue(rows['State']['origin'].endswith('/types.h:2'))

    def test_failures_preserve_current_and_clean_staging(self):
        put(self.headers / 'types.h', 'typedef int Value;')
        index = self.cli('--sdk', self.sdk)
        contents = sorted(self.cache.iterdir())
        put(self.copy / 'types.h', '// empty')
        with self.assertRaisesRegex(ValueError, 'no declarations'):
            self.cli('--rebuild')
        self.assertEqual(contents, sorted(self.cache.iterdir()))
        self.assertEqual(index.name, (self.cache / 'current').read_text())
        with patch.object(assets, 'measure_layouts', side_effect=RuntimeError('probe')):
            with self.assertRaisesRegex(RuntimeError, 'probe'):
                self.cli('--rebuild', '--measure')
        self.assertEqual(contents, sorted(self.cache.iterdir()))
        self.assertEqual(index.name, (self.cache / 'current').read_text())
        self.assertEqual(self.rows(index)[0]['name'], 'Value')

    def test_measured_instances_use_exact_names_and_architectures(self):
        put(self.headers / 'c++/v1/vector', 'class _LIBCPP_TEMPLATE_VIS vector {\n')
        put(self.sdk / 'Swift.swiftmodule/arm64-apple-macos.swiftinterface', 'public struct Array<Element> {\n')
        def compiler(cmd, **kwargs):
            self.assertEqual(cmd[0], 'xcrun')
            if '--show-sdk-path' in cmd:
                return str(self.sdk)
            if cmd[1] == 'swiftc':
                return '\n'.join(f'define i64 @zw_{i}() {{ entry: ret i64 8 }}' for i in range(18))
            self.assertEqual(cmd[1], 'clang++')
            count = kwargs['input'].count('sizeof(')
            return '@zw_metrics = constant [' + ', '.join(['i64 16, i64 8'] * count) + ']'
        self.mock_check_output.side_effect = compiler
        index = self.cli('--sdk', self.sdk, '--measure')
        rows = self.rows(index)
        for name in ('vector<int>', 'vector<bool>', 'Array<Int>'):
            self.assertEqual({r['arch'] for r in rows if r['name'] == name}, {'arm64', 'x86_64'})
        self.assertFalse(any('size' in r for r in rows if r['name'] in ('vector', 'Array')))
        self.assertEqual(json.loads((index / 'manifest.json').read_text())['declarations'], 2)
        self.assertEqual(index, self.cli('--rebuild', '--measure'))

    def test_fetch_verified_archive_and_reuse_extraction(self):
        local = self.root / 'archives'
        original = put(local / 'qtbase/data.7z', 'synthetic archive')
        checksum = hashlib.sha1(original.read_bytes()).hexdigest()
        header = './lib/QtCore.framework/Versions/A/Headers/qthing.h'
        def output(cmd, **kwargs):
            if cmd[0] == 'bsdtar':
                return header + '\nlib/QtCore.framework/QtCore\n'
            self.assertEqual(cmd[0], 'curl')
            if cmd[-1].endswith('Updates.xml'):
                return b'''<Updates><PackageUpdate><Name>qt.qt6.681.clang_64</Name><Version>6.8.1-0</Version>
<DownloadableArchives>qtother-mac.7z,qtbase-mac.7z</DownloadableArchives></PackageUpdate></Updates>'''
            self.assertTrue(cmd[-1].endswith('qtbase-mac.7z.sha1'))
            return checksum
        def extract(cmd, **kwargs):
            self.assertEqual(cmd[:2], ['bsdtar', '-xf'])
            self.assertEqual(Path(cmd[-1]).read_text().strip(), header)
            put(Path(cmd[cmd.index('-C') + 1]) / header, 'class Q_CORE_EXPORT QThing {\n')
        self.mock_check_output.side_effect = output
        self.mock_run.side_effect = extract
        args = ('--no-sdk', '--fetch-qt', ' qtbase ', '--archive-cache', local)
        index = self.cli(*args)
        self.assertEqual(self.rows(index)[0]['name'], 'QThing')
        self.assertEqual(index, self.cli(*args))
        self.mock_run.assert_called_once()
        self.assertEqual(original.read_text(), 'synthetic archive')
        self.assertFalse(list((self.home / 'Downloads').rglob('archive.7z')))
        self.mock_check_output.reset_mock()
        self.assertEqual(index, self.cli('--rebuild'))
        self.mock_check_output.assert_not_called()

    def test_failed_extraction_is_never_marked_complete(self):
        original = put(self.root / 'qtbase/data.7z', 'synthetic archive')
        dest = self.root / 'download'
        self.mock_check_output.side_effect = RuntimeError('bad archive')
        with self.assertRaisesRegex(RuntimeError, 'bad archive'):
            assets.unpack_qt(dest, hashlib.sha1(original.read_bytes()).hexdigest(), 'qtbase', self.root, [], '')
        self.assertEqual(list(dest.iterdir()), [])
        self.assertTrue(original.is_file())

    def test_empty_extraction_does_not_poison_cache(self):
        original = put(self.root / 'qtbase/data.7z', 'synthetic archive')
        dest = self.root / 'download'
        self.mock_check_output.side_effect = None
        self.mock_check_output.return_value = 'lib/QtCore.framework/QtCore\n'
        result = assets.unpack_qt(dest, hashlib.sha1(original.read_bytes()).hexdigest(), 'qtbase', self.root, [], '')
        self.assertIsNone(result)
        self.assertEqual(list(dest.iterdir()), [])
        self.mock_run.assert_not_called()

    def test_corrupt_shard_is_repaired_once(self):
        put(self.headers / 'types.h', 'typedef int Value;')
        initial = self.cli('--sdk', self.sdk)
        shard = next(initial.glob('*.jsonl'))
        good = shard.read_bytes()
        shard.write_bytes(b'!' * len(good))
        repaired = self.cli('--rebuild')
        self.assertNotEqual(initial, repaired)
        self.assertEqual((repaired / shard.name).read_bytes(), good)
        self.assertEqual(self.cli('--rebuild'), repaired)
        self.assertTrue(shard.exists())

    def test_all_shards_and_multiple_flushes(self):
        names = {assets.bucket(f'Sample{i}'): f'Sample{i}' for i in range(10000)}
        self.assertEqual(len(names), 256)
        lines = [f'typedef int {name};' for name in names.values()]
        lines.extend(f'typedef Type{i} Repeated;' for i in range(600))
        put(self.headers / 'many.h', '\n'.join(lines))
        index = self.cli('--sdk', self.sdk)
        self.assertEqual(len(list(index.glob('*.jsonl'))), 256)
        self.assertEqual(len(self.rows(index)), len(lines))
        self.assertEqual(index, self.cli('--rebuild'))


if __name__ == '__main__':
    unittest.main()
