#!/usr/bin/env python3
"""Copy SDK and library interfaces into separate, versioned offline packs."""
import argparse
from collections import Counter, defaultdict
import hashlib
import xml.etree.ElementTree as ET
import json
import os
import plistlib
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

HOME = Path.home() / 'Library/Application Support/dev.zword.studio'
IDENT = r'([A-Za-z_][A-Za-z_0-9]*)'
SWIFT = re.compile(r'\b(?:public|open)\s+(?:(?:static|class|final|mutating|nonisolated|override|indirect)\s+)*(?:struct|class|enum|protocol|typealias|actor|func|var|let)\s+' + IDENT)
OBJC = re.compile(r'^@(?:interface|protocol)\s+' + IDENT)
TAG = re.compile(r'^(?:typedef\s+)?(?:struct|class|union|enum(?:\s+(?:class|struct))?)\s+'
                 r'(?:(?:[A-Z_0-9]+_EXPORT|_LIBCPP_\w+)\s+)*' + IDENT +
                 r'(?=\s*(?:$|[{:;<]|final\b))')
ENUM_ALIAS = re.compile(r'^typedef\s+(?:NS|CF)_(?:CLOSED_|ERROR_|EXTENSIBLE_)?(?:ENUM|OPTIONS)\s*\([^,]+,\s*' + IDENT + r'\s*\)')
CALLBACK = re.compile(r'^typedef\s+[^;{}()]+\(\s*[*^]\s*' + IDENT + r'\s*\)\s*\(')
TYPEDEF = re.compile(r'^typedef\s+[^;{}()]+?(?:\s+|\*)\**' + IDENT + r'\s*;')
USING = re.compile(r'^using\s+' + IDENT + r'\s*=')
METHOD = re.compile(r'^[+\-]\s*\([^)]*\)\s*' + IDENT + r'\s*[:;]')
FUNC = re.compile(r'^(?:(?:[\w:*&<>]+\s+){1,9}\**|(?=objc_|swift_))' + IDENT + r'\s*\(')
PROPERTY = re.compile(r'^@property\b.*?\s+\**' + IDENT + r'\s*(?:;|API_)')
SOURCE = {'.h', '.hpp', '.hxx', '.inc', '.inl', '.modulemap', '.swiftinterface', '.swiftdoc', '.apinotes', '.qdoc', '.qdocinc', '.tcc', '.def'}


def xcrun(*args):
    return subprocess.check_output(['xcrun', *args], text=True).strip()


def keep(p, qt):
    if p.name.lower().startswith(('license', 'copying', 'notice')):
        return True
    if qt:
        return (p.parts[0] in ('include', 'metatypes', 'modules', 'doc') or
                'Headers' in p.parts or 'Modules' in p.parts or p.suffix in SOURCE)
    return (p.parts[:2] == ('usr', 'include') or p.name.startswith('SDKSettings.') or
            'Headers' in p.parts or 'PrivateHeaders' in p.parts or p.suffix in SOURCE)


def digest(path, algorithm='sha256'):
    value = hashlib.new(algorithm)
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            value.update(chunk)
    return value.hexdigest()


def atomic_text(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as handle:
        tmp = Path(handle.name)
    try:
        tmp.write_text(text, encoding='utf-8')
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


def walk_error(error):
    # An unreadable directory must not look like a source deletion.
    raise error


def copy_tree(src, dst, qt=False, *, inventory=None, owner='installed'):
    src = src.resolve(strict=True)
    if dst.resolve().is_relative_to(src):
        raise ValueError('destination inside source')
    counts = Counter()
    sources = {}
    if inventory and inventory.exists():
        sources = json.loads(inventory.read_text(encoding='utf-8'))
    previous = sources.pop(owner, {})
    shared = {name for files in sources.values() for name in files}
    current = {}
    for folder, dirs, files in os.walk(src, followlinks=False, onerror=walk_error):
        folder = Path(folder)
        dirs[:] = [d for d in dirs if not d.endswith('.dSYM') and not d.startswith('.')]
        for name in files:
            source = folder / name
            relative = source.relative_to(src)
            if not keep(relative, qt) or source.is_symlink() or not source.is_file():
                continue
            info = source.stat()
            dest = dst / relative
            if not dest.resolve().is_relative_to(dst.resolve()):
                raise ValueError('invalid asset destination')
            counts['files'] += 1
            counts['bytes'] += info.st_size
            checksum = current[relative.as_posix()] = digest(source)
            if dest.is_file() and dest.stat().st_size == info.st_size and digest(dest) == checksum:
                continue
            dest.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as handle:
                tmp = Path(handle.name)
            try:
                shutil.copy2(source, tmp)
                os.replace(tmp, dest)
            finally:
                tmp.unlink(missing_ok=True)
            counts['copied'] += 1
    if not counts['files']:
        raise ValueError(f'no interfaces in {src}')
    if inventory:
        # Older installations have no inventory. Never prune untracked files,
        # local edits or paths still supplied by another Qt package.
        for name in previous.keys() - current.keys() - shared:
            old = dst / name
            if (old.resolve().is_relative_to(dst.resolve()) and not old.is_symlink()
                    and old.is_file() and digest(old) == previous[name]):
                old.unlink()
                counts['removed'] += 1
        sources[owner] = current
        atomic_text(inventory, json.dumps(sources, sort_keys=True, ensure_ascii=False))
    print(dst, dict(counts), flush=True)


def bucket(key):
    value = 0
    for b in key.encode():
        value = (value * 31 + b) & 255
    return f'{value:02x}'


def has_headers(directory):
    return any(p.suffix in ('.h', '.hpp', '.hxx') and not p.is_symlink() and p.is_file()
               for p in directory.rglob('*'))


def unpack_qt(dest, checksum, module, local, curl, url):
    dest.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(dir=dest, prefix='incoming-'))
    try:
        file = work / 'archive.7z'
        source = local / module / 'data.7z' if local else None
        if source and source.is_file():
            shutil.copyfile(source, file)
        if not file.exists() or digest(file, 'sha1') != checksum:
            for root in ('https://download.qt.io/', 'https://qt.mirror.constant.com/',
                         'https://ftp.jaist.ac.jp/pub/qtproject/'):
                candidate = url.replace('https://download.qt.io/', root)
                result = subprocess.run(curl + ['--max-filesize', '530000000', candidate, '-o', file])
                if result.returncode == 0 and digest(file, 'sha1') == checksum:
                    break
            else:
                raise ValueError(f'no verified Qt archive for {module}')
        output = work / 'files'
        output.mkdir()
        paths = []
        for raw in subprocess.check_output(['bsdtar', '-tf', file], text=True).splitlines():
            path = raw.removeprefix('./')
            if (re.fullmatch(r'(?:lib/Qt[A-Za-z0-9]+\.framework/Versions/A/(?:Headers|Modules)/|include/|modules/|metatypes/|doc/|LICENSE)[A-Za-z0-9_./+-]+', path)
                    and '..' not in Path(path).parts and not path.endswith('/')):
                paths.append(raw)
        if paths:
            members = work / 'paths.txt'
            members.write_text('\n'.join(paths) + '\n', encoding='utf-8')
            subprocess.run(['bsdtar', '-xf', file, '-C', output, '-T', members], check=True)
            members.unlink()
        file.unlink()
        if not has_headers(output):
            shutil.rmtree(work)
            return None
        atomic_text(dest / 'complete', work.name)
        return output
    except BaseException:
        shutil.rmtree(work, ignore_errors=True)
        raise


def qt_archives(cache, modules, local=None):
    """Fetch official dual-arch Qt 6.8.1 interfaces without installing Qt."""
    base = 'https://download.qt.io/online/qtsdkrepository/mac_x64/desktop/qt6_681/qt6_681/'
    curl = ['curl', '--proto', '=https', '--proto-redir', '=https', '--max-time', '240', '--retry', '2', '-fsSL']
    xml = ET.fromstring(subprocess.check_output(curl + [base + 'Updates.xml']))
    requested = {part.strip() for part in modules.split(',') if part.strip()}
    if not requested:
        raise ValueError('specify at least one Qt module')
    found = set()
    yielded = set()
    for entry in xml.iter('PackageUpdate'):
        pack, version = entry.findtext('Name', ''), entry.findtext('Version', '')
        if not re.fullmatch(r'qt\.qt6\.681\.[a-z0-9_.]*clang_64', pack) or not re.fullmatch('[0-9.-]+', version):
            continue
        for archive in map(str.strip, entry.findtext('DownloadableArchives', '').split(',')):
            if not re.fullmatch(r'qt[a-z0-9]+-[A-Za-z0-9_.-]+\.7z', archive):
                continue
            module = archive.split('-')[0]
            if module not in requested and 'all' not in requested:
                continue
            url = base + pack + '/' + version + archive
            checksum = subprocess.check_output(curl + [url + '.sha1'], text=True).split()[0]
            if not re.fullmatch('[0-9a-f]{40}', checksum):
                raise ValueError('invalid upstream archive digest')
            dest = cache / module / checksum
            marker = dest / 'complete'
            headers = None
            if marker.is_file():
                work = dest / marker.read_text(encoding='utf-8')
                if not work.resolve().is_relative_to(dest.resolve()):
                    raise ValueError('invalid package directory')
                if has_headers(work / 'files'):
                    headers = work / 'files'
            if headers is None:
                headers = unpack_qt(dest, checksum, module, local, curl, url)
            if headers is not None:
                found.add(module)
                key = (module, checksum)
                if key not in yielded:
                    yielded.add(key)
                    yield f'{pack}/{archive}', headers
    missing = requested - found - {'all'}
    if missing or not found:
        raise ValueError(f'no Qt headers for {sorted(missing or requested)}')


def pack_id(rel):
    if rel.parts[:2] == ('SDKs', 'Apple'):
        return '/'.join(rel.parts[:3])
    if rel.parts[0] == 'Libraries':
        return '/'.join(rel.parts[:4])
    return rel.parts[0]


def declarations(path, rel):
    swift = path.suffix == '.swiftinterface'
    qt = rel.parts[:2] == ('Libraries', 'Qt')
    libcxx = 'c++' in rel.parts
    cpp = libcxx or qt or path.suffix in ('.hpp', '.hxx')
    extensionless = not path.suffix and (libcxx or (qt and ('Headers' in rel.parts or 'include' in rel.parts)))
    if not (swift or path.suffix in ('.h', '.hpp', '.hxx') or extensionless):
        return
    if swift and not path.name.endswith('-apple-macos.swiftinterface'):
        return
    module = next((part.rsplit('.', 1)[0] for part in reversed(rel.parts[:-1])
                   if part.endswith(('.framework', '.swiftmodule'))), None)
    if not module and qt:
        module = next((name for folder, name in zip(rel.parts, rel.parts[1:-1])
                       if folder == 'include' and name.startswith('Qt')), 'Qt')
    module = module or ('libc++' if libcxx else 'Darwin')
    lang = 'Swift' if swift else 'C++' if cpp else 'Objective-C' if '.framework' in str(rel) or 'objc' in rel.parts else 'C'
    arch = path.name.split('-')[0] if swift else None
    with path.open(encoding='utf-8', errors='replace') as lines:
        yield from parse_lines(lines, rel, lang, module, arch)


def parse_lines(lines, rel, lang, module, arch):
    swift = lang == 'Swift'
    pack = pack_id(rel)
    comment = []
    in_comment = False
    for no, raw in enumerate(lines, 1):
        line = raw.strip()
        if not line or len(line) > 1200:
            comment.clear()
            continue
        if line.startswith('/*') or in_comment or line.startswith('//'):
            if line.startswith('/*') or in_comment:
                in_comment = '*/' not in line
            comment.append(line.strip('/* '))
            comment = comment[-6:]
            continue
        doc = ' '.join(comment).strip()[:512]
        comment.clear()
        if line.startswith(('#','return ', 'if ', 'using namespace ', 'namespace ', 'friend ', 'static_assert')):
            continue
        if swift:
            match = SWIFT.search(line)
        else:
            match = (OBJC.match(line) or ENUM_ALIAS.match(line) or CALLBACK.match(line)
                     or TYPEDEF.match(line) or USING.match(line) or TAG.match(line)
                     or PROPERTY.match(line) or METHOD.match(line) or FUNC.match(line))
        if not match:
            continue
        name = match[1]
        if len(name)>128 or name in {'class','final','enum','struct','if','switch','for','while','return','operator','else','const','static','void','int','long','short','public','private','inline','unsigned','signed'}:
            continue
        if line.startswith(('struct ', 'class ')) and line.endswith(';') and '(' not in line and '{' not in line:
            continue
        if name in {'__attribute__', '__declspec', 'alignas', 'decltype', 'sizeof', 'alignof',
                    'API_AVAILABLE', 'API_UNAVAILABLE', 'API_DEPRECATED', 'API_DEPRECATED_WITH_REPLACEMENT'}:
            continue
        record = dict(name=name, language=lang, module=module, pack_id=pack,
                      declaration=line[:768], origin=f'{rel}:{no}')
        if arch:
            record['arch'] = arch
        if doc:
            record['doc'] = doc
        yield record


def sdk_name(sdk):
    # Xcode can return a versioned symlink to MacOSX.sdk. Keep the identity
    # from the actual SDK settings even after resolving the source path.
    versions = set()
    for name in ('SDKSettings.json', 'SDKSettings.plist'):
        path = sdk / name
        if path.is_file() and not path.is_symlink():
            data = json.loads(path.read_text()) if name.endswith('.json') else plistlib.loads(path.read_bytes())
            if data.get('Version') is not None:
                versions.add(str(data['Version']))
    match = re.fullmatch(r'MacOSX(\d+(?:\.\d+)*)?\.sdk', sdk.name)
    if not match:
        raise ValueError('provide a macOS SDK directory')
    if match[1] and not versions:
        versions.add(match[1])
    if len(versions) != 1 or not re.fullmatch(r'\d+(?:\.\d+)*', next(iter(versions))):
        raise ValueError('missing or conflicting SDK version')
    return 'MacOSX' + versions.pop() + '.sdk'


def measure_layouts(assets, stage):
    # Only probe explicit instantiations. Never propagate vector<int>'s size
    # to a different allocator, specialization or standard-library version.
    sdk = Path(xcrun('--sdk', 'macosx', '--show-sdk-path')).resolve()
    sdk_origin = 'SDKs/Apple/' + sdk_name(sdk)
    if not (assets / sdk_origin).is_dir():
        legacy = assets / 'SDKs/Apple/MacOSX.sdk'
        if not legacy.is_dir() or sdk_name(legacy) != sdk_name(sdk):
            raise ValueError('--measure requires the active SDK copy')
        sdk_origin = legacy.relative_to(assets).as_posix()
    if sdk_name(assets / sdk_origin) != sdk_name(sdk):
        raise ValueError('active SDK and copied SDK version disagree')
    qt_roots = sorted((assets/'Libraries'/'Qt').glob('*/macos'))
    for arch in ('x86_64', 'arm64'):
        target = arch+'-apple-macos13.0'
        swift = ['Int','UInt','Bool','Double','Float','String','Array<Int>', 'Optional<String>', 'Dictionary<Int, String>']
        expressions = [f'MemoryLayout<{name}>.{attr}' for name in swift for attr in ('size','alignment')]
        source = '\n'.join(f'@_cdecl("zw_{i}") public func zw_{i}() -> Int {{ {expr} }}'
                           for i, expr in enumerate(expressions))
        ir = subprocess.check_output(['xcrun','swiftc','-parse-as-library','-target',target,'-O','-emit-ir',
                                      '-module-name','ZwordSize','-'], input=source, text=True)
        sizes = {int(i): int(size) for i,size in re.findall(r'define [^\n]+ @zw_(\d+)\(\)[^{]*\{\s*entry:\s*ret i64 (\d+)', ir)}
        for i, name in enumerate(swift):
            if i*2 in sizes and i*2+1 in sizes:
                yield dict(name=name, language='Swift', module='Swift', pack_id=sdk_origin,
                           declaration=name, origin=sdk_origin+' · swiftc MemoryLayout',
                           arch=arch, size=sizes[2*i], alignment=sizes[2*i+1])
        for qt in [None, *qt_roots]:
            if qt is None:
                module = 'libc++'
                names = ['std::string','std::vector<int>','std::vector<bool>','std::shared_ptr<int>',
                         'std::unique_ptr<int>','std::map<int, int>', 'std::optional<int>']
                source = ''.join(f'#include <{h}>\n' for h in ['string','vector','memory','map','optional'])
                origin = sdk_origin+'/usr/include/c++/v1'
                flags = []
            else:
                module = 'QtCore'
                headers = qt/'lib/QtCore.framework/Versions/A/Headers'
                if not (headers/'QString').is_file():
                    continue
                overlay = stage / ('probe-'+qt.parent.name)
                overlay.mkdir(exist_ok=True)
                if not (overlay/'QtCore').exists():
                    (overlay/'QtCore').symlink_to(headers, target_is_directory=True)
                names = ['QString','QByteArray','QVariant','QPoint','QRect','QSize','QList<int>','QMap<int, int>','QObject']
                source = '#ifdef __arm64__\n#include <arm_acle.h>\n#endif\n' + ''.join(
                    '#include <QtCore/' + name.split('<')[0] + '>\n' for name in names)
                flags = ['-I', overlay]
                origin = str(headers.relative_to(assets))
            probes = ','.join(f'sizeof({n}),alignof({n})' for n in names)
            source += 'extern "C" const unsigned long long zw_metrics[] = {'+probes+'};'
            ir = subprocess.check_output(['xcrun','clang++','-std=c++20','-target',target,*flags,
                                          '-S','-emit-llvm','-o','-','-xc++','-'],input=source,text=True)
            line = next(row for row in ir.splitlines() if row.startswith('@zw_metrics = '))
            vals = list(map(int,re.findall(r'i64 (\d+)',line)))
            if len(vals) != len(names)*2:
                raise ValueError('unexpected compiler output')
            for i, name in enumerate(names):
                yield dict(name=name.removeprefix('std::'), language='C++', module=module,
                           pack_id=(sdk_origin if qt is None else str(qt.relative_to(assets))),
                           declaration=name, origin=origin+' · clang++ sizeof / alignof', arch=arch,
                           size=vals[2*i], alignment=vals[2*i+1])


def index_files(assets):
    # Preserve previous generations and edited legacy files. Do not present
    # identical declarations twice after adding the first versioned copy.
    legacy = assets / 'SDKs/Apple/MacOSX.sdk'
    versioned = None
    if legacy.is_dir() and not legacy.is_symlink():
        try:
            versioned = legacy.with_name(sdk_name(legacy))
        except ValueError:
            pass
    for folder, dirs, files in os.walk(assets, onerror=walk_error):
        dirs.sort()
        for name in sorted(files):
            source = Path(folder) / name
            if not source.is_symlink() and source.is_file():
                if versioned and source.is_relative_to(legacy):
                    other = versioned / source.relative_to(legacy)
                    if (other.is_file() and not other.is_symlink() and other.resolve().is_relative_to(assets)
                            and digest(source) == digest(other)):
                        continue
                yield source


def write_index(assets, stage, measure):
    # Bound memory and avoid holding 256 descriptors open at the same time.
    shards = defaultdict(bytearray)
    stats = Counter()
    packs = defaultdict(set)
    seen = set()

    def flush(shard):
        if shards[shard]:
            with (stage / (shard + '.jsonl')).open('ab') as output:
                output.write(shards[shard])
            shards[shard].clear()

    def emit(record):
        packs[record['pack_id']].add(record['module'])
        shard = bucket(record['name'])
        line = json.dumps(record, ensure_ascii=False, separators=(',', ':')) + '\n'
        shards[shard].extend(line.encode('utf-8'))
        if len(shards[shard]) >= 65536:
            flush(shard)

    if measure:
        with tempfile.TemporaryDirectory(dir=stage) as probe:
            for record in measure_layouts(assets, Path(probe)):
                emit(record)
                stats['measured_layouts'] += 1
    for source in index_files(assets):
        rel = source.relative_to(assets)
        stats['files'] += 1
        stats['bytes'] += source.stat().st_size
        for record in declarations(source, rel):
            key = (record['pack_id'], record['language'], record['module'], record.get('arch'),
                   record['name'], record['declaration'])
            if key in seen:
                continue
            seen.add(key)
            emit(record)
            stats[record['language']] += 1
    if not seen:
        raise ValueError('no declarations found, retaining prior index')
    for shard in shards:
        flush(shard)
    modules = sorted(set().union(*packs.values()))
    summary = dict(stats, declarations=len(seen), modules=modules,
                   packs={key: sorted(packs[key]) for key in sorted(packs)})
    (stage / 'manifest.json').write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding='utf-8')
    return summary


def build_index(assets, cache, measure):
    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=cache) as tmp:
        stage = Path(tmp) / 'index'
        stage.mkdir()
        summary = write_index(assets, stage, measure)
        hashes = {p.name: digest(p) for p in sorted(stage.iterdir())}
        identity = hashlib.sha256(json.dumps(hashes).encode()).hexdigest()
        dest = cache / ('docs-' + identity)
        # Keep older copies intact. Reuse a repaired generation on later runs.
        suffix = 0
        while dest.exists():
            if (dest.is_dir() and {p.name for p in dest.iterdir()} == hashes.keys()
                    and all((dest / name).is_file() and digest(dest / name) == checksum
                            for name, checksum in hashes.items())):
                break
            suffix += 1
            dest = cache / f'docs-{identity}-{suffix}'
        else:
            stage.rename(dest)
        pointer = cache / 'current'
        if not pointer.is_file() or pointer.read_bytes() != dest.name.encode():
            atomic_text(pointer, dest.name)
    print('Documentation', len(summary['modules']), 'modules', summary['declarations'], 'declarations', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--home', type=Path, default=HOME)
    parser.add_argument('--measure', action='store_true', help='compile size/alignment probes using the active Apple SDK and trusted Qt copies')
    parser.add_argument('--sdk', type=Path, help='Apple SDK, defaults to the active macOS SDK')
    parser.add_argument('--no-sdk', action='store_true', help='copy library resources only')
    parser.add_argument('--qt', action='append', type=Path, default=[], help='installed Qt prefix, repeatable')
    parser.add_argument('--fetch-qt', metavar='MODULES', help='Qt 6.8.1 package names, e.g. qtbase,qtdeclarative or all')
    parser.add_argument('--archive-cache', type=Path, help='optional predownloaded Qt <module>/data.7z files, verified against Qt metadata')
    parser.add_argument('--rebuild', action='store_true', help='parse existing copies without changing originals')
    args = parser.parse_args()
    home = args.home.expanduser().resolve()
    assets = home / 'Assets'
    cache = home / 'TypePacks'

    def install(src, pack, owner):
        inventory = cache / 'inventory' / pack / 'files.json'
        copy_tree(src, assets / pack, qt=pack.parts[0] == 'Libraries', inventory=inventory, owner=owner)

    if not args.rebuild:
        if not args.no_sdk:
            sdk = (args.sdk or Path(xcrun('--sdk', 'macosx', '--show-sdk-path'))).resolve(strict=True)
            install(sdk, Path('SDKs/Apple') / sdk_name(sdk), 'sdk')
        if args.fetch_qt:
            downloads = home / 'Downloads/Qt/6.8.1'
            packages = list(qt_archives(downloads, args.fetch_qt, args.archive_cache))
            for owner, src in packages:
                install(src, Path('Libraries/Qt/6.8.1/macos'), owner)
        for qt in args.qt:
            modules = sorted((qt / 'modules').glob('*.json'))
            versions = {json.loads(f.read_text()).get('version') for f in modules}
            if len(versions) != 1 or not re.fullmatch(r'\d+\.\d+\.\d+', str(next(iter(versions)))):
                raise ValueError(f'{qt} needs consistent Qt modules/*.json version metadata')
            prefix = hashlib.sha256(os.fsencode(qt.resolve())).hexdigest()
            install(qt, Path('Libraries/Qt') / versions.pop() / 'macos', 'installed-' + prefix)
    if not assets.exists():
        parser.error('no assets to parse')
    build_index(assets, cache, args.measure)


if __name__ == '__main__':
    main()
