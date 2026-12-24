#!/usr/bin/env python3
"""Continuous local quality review of a swift/AppKit executable with zword.

This is the rolling review aid for the local verification sample. The sample
is passed by path (`--app` / `--binary`); nothing about it is stored in the
repository and it is never copied or executed. It is meant to be rerun after
every engine iteration:

    python3 -I -B scripts/check-objc-main.py --engine <zword> \
        [--app <path.app> | --binary <exe>] [--samples N] [--json report.json]

Two parts are reported separately:

1. `main` in each architecture slice: the source-level startup output
   required for AppKit/UIKit entries. This part is the pass/fail gate. A
   universal binary is analyzed per slice with `--image 0` (x86_64) and
   `--image 1` (arm64); a thin binary has one slice and is analyzed without
   `--image` (passing `--image` to a thin binary selects a dyld shared cache
   image instead and is not a valid slice selector).
2. A sample of other methods from the image's own symbol table: Objective-C
   methods, Swift methods (named and file-private), thunks and entry
   trampolines. Each decompiled function is scored per issue category and
   the report lists `file:method` findings rather than a single verdict.
   These general-method findings are informational quality targets by
   default; they affect the exit status only with `--strict-methods`.

Issue categories (all are generic quality defects, not sample answers):

    headname   function / call names with raw, unreadable spellings
               (`Module_Class_method_Type_...`, `Foundation_Data___allocating_init`,
               file-private `_8F89...` discriminators, `type_metadata_accessor_for_`)
    receiver   `receiver class unknown` left on a message send
    inferred   `arguments inferred` annotations on calls
    lowering   runtime lowering left in expressions (`objc_msgSend*(` calls,
               `objc_opt_self(`, `objc_allocWithZone`, `objc_retainAutoreleased...`)
    extern     `extern` globals declared inside a function body
    globals    synthetic `g_<vaddr>` globals (class/import reference slots)
    opaque     `__opaque(...)` / `instruction semantics are not implemented`
    ir-labels  long `direct_field_offset_for_` / `type_metadata_for_` /
               `_s8...` symbols used directly as values
    stub       function body is only a tail-call/jump stub with no readable
               work (when `--show` used, useful context; not counted unless
               it repeats raw names)
    unknown    reports `status` not complete/partial-complete (failed or
               not_found lookups are listed separately)

Swift-style metrics (separate from the issue categories above, reported for
Swift-defined methods only: symbols whose raw name starts with `_$s`/`_$S`, plus
dynamic-constructor methods whose demangled name mentions `type metadata
constructor`):

    swift_header     1 when the signature line reads `func <Swift name>(`
    let_var          `let x =` / `var x =` local declarations
    c_types          C spellings `uint64_t` / `int32_t` / `uint128_t` / `size_t` / ...
    struct_s         `struct s_<addr>_<n>` synthetic struct declarations
    c_casts          C casts `*(uint64_t*)`, `(struct s_...)`, `(uint64_t *)`
    result_register  synthetic return-register helpers `__result_rdx()`, `__result_rax()`
    swift_runtime    implicit Swift runtime calls that source-level Swift does
                     not show: `swift_bridgeObjectRetain/Release`,
                     `swift_retain(_n)/release(_n)`, `swift_beginAccess`/`endAccess`,
                     `swift_isUniquelyReferenced_nonNull_native`, `swift_allocObject`,
                     `swift_unknownObjectWeakInit/Assign`, `swift_initStaticObject`,
                     `swift_once`, `__trap(` (notes: `semantic` names never match
                     `beginAccess`/`endAccess`)
    self_fields      `self.<name>` member accesses
    field_offset     `direct_field_offset_for_...` field-offset symbols
    metadata         `type_metadata_accessor_for_` / `type_metadata_for_` symbols
    raw_stdlib       raw stdlib linkage names `_sS...` / `_ss...` (not `_s8...`,
                     which is an application symbol)
    opaque           `__opaque(` / `instruction semantics are not implemented`
    inferred         `arguments inferred` annotations
    raw_strings      big integer hex literals (`0x` + 12 or more digits) that
                     hide Swift string/data immediates
    long_ids         identifiers longer than 40 characters, excluding Swift
                     runtime calls (which are counted under swift_runtime)
    lines            pseudocode lines

Counts are occurrence counts in comment-free code. The summary prints the share
of Swift methods that meet each style property. `--focus` / `--symbol` print the
metrics for one function without changing the sample.
"""
import argparse
import collections
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent

DEFAULT_DELEGATE = 'AppDelegate'
DEFAULT_MODULE = None  # taken from the binary's Swift symbols if omitted


# ----------------------------------------------------------------------------
# main gate (same criteria as the earlier acceptance helper)
# ----------------------------------------------------------------------------

def delegate_pattern(name):
    if '.' in name:
        return re.escape(name) + r'(?!\w)'
    return r'(?:[A-Za-z_]\w*\.)?' + re.escape(name) + r'\b'


def strip_comments(text):
    def blank(match):
        return ''.join('\n' if char == '\n' else ' ' for char in match.group(0))
    text = re.sub(r'/\*.*?\*/', blank, text, flags=re.S)
    return '\n'.join(line.split('//', 1)[0] for line in text.splitlines())


def shape(text):
    code = strip_comments(text)
    lines = code.splitlines()
    header = None
    for index, line in enumerate(lines):
        if re.search(r'\bmain\s*\(', line):
            header = index
            break
    externs = [(index, line.strip()) for index, line in enumerate(lines)
               if re.match(r'^\s*extern\b', line)]
    return code, lines, header, externs


def main_source_checks(text, delegate_name=DEFAULT_DELEGATE):
    checks = []

    def add(name, ok, detail=''):
        checks.append((name, bool(ok), detail))

    deleg = delegate_pattern(delegate_name)
    app_extern = re.compile(r'^extern\b[^;]*\bNSApplication\b\s*\*+\s*app\s*;')
    delegate_extern = re.compile(r'^extern\b[^;]*' + deleg + r'\s*\*+\s*delegate\s*;')
    alloc_init = r'\[\[\s*' + deleg + r'\s+alloc\s*\]\s*init\s*\]'

    code, lines, header, externs = shape(text)
    add('main function definition present', header is not None)
    if header is None:
        return checks
    add('main is a function body', '{' in ''.join(lines[header:]))
    before = [line for index, line in externs if index < header]
    inside = [line for index, line in externs if index >= header]
    add('extern declarations at file scope', bool(before) and not inside, repr(inside or before))
    add('no extern inside main body', not inside, repr(inside))
    add('all externs are the two Swift globals',
        bool(before) and all(app_extern.match(line) or delegate_extern.match(line)
                             for line in before), repr(before))
    add('app declared extern NSApplication *', any(app_extern.match(line) for line in before),
        repr(before))
    add('delegate declared extern <delegate class> *',
        any(delegate_extern.match(line) for line in before), repr(before))
    add('exactly two extern declarations', len(before) == 2, repr(before))

    add('no synthetic g_<address> globals', not re.search(r'\bg_[0-9a-fA-F]{4,}\b', text))
    add('no mangled ___C_ names', '___C_' not in text)
    add('no type_metadata_accessor_for_ names', 'type_metadata_accessor_for_' not in text)
    add('no receiver class unknown', 'receiver class unknown' not in text)
    add('no arguments inferred annotation', 'arguments inferred' not in text)

    add('NSApplication sharedApplication message',
        bool(re.search(r'\[\s*NSApplication\s+sharedApplication\s*\]', code)))
    add('app assigned from sharedApplication',
        bool(re.search(r'\bapp\s*=\s*\[\s*NSApplication\s+sharedApplication\s*\]', code)))
    add('delegate alloc init message', bool(re.search(alloc_init, code)))
    add('delegate assigned from alloc init',
        bool(re.search(r'\bdelegate\s*=\s*' + alloc_init, code)))
    prop = re.search(r'\bapp\.delegate\s*=\s*delegate\b', code)
    setter = re.search(r'\[\s*app\s+setDelegate\s*:\s*delegate\s*\]', code)
    add('delegate property or setDelegate: assignment', bool(prop or setter),
        'property' if prop else ('setDelegate:' if setter else 'missing'))
    add('[app run] message', bool(re.search(r'\[\s*app\s+run\s*\]', code)))
    add('return 0;', bool(re.search(r'\breturn\s+0\s*;', code)))
    add('NSApplication type name present', bool(re.search(r'\bNSApplication\b', code)))
    add('delegate class type name present', bool(re.search(r'\b' + deleg, code)))
    lowered = re.search(
        r'\bobjc_(?:msgSend\w*|opt_self|opt_class|allocWithZone|alloc_init|alloc'
        r'|retainAutoreleasedReturnValue|retain|release|autoreleasePool\w*)\b', code)
    add('no runtime lowering in main', lowered is None, lowered.group(0) if lowered else '')
    return checks


# ----------------------------------------------------------------------------
# per-method review
# ----------------------------------------------------------------------------

NAMED_FILE_PRIVATE = re.compile(
    r'(?:\b[A-Z]\w* in _)?_[0-9A-F]{24,64}(?=LL|\b|\))', re.ASCII)
# Raw Swift-mangled display names printed by the C identifier rules: a
# module/class prefix followed by type spelling and a type-encoding suffix.
RAW_SWIFT_NAME = re.compile(
    r'\b[A-Za-z]\w*_[A-Z]\w*_[a-z]\w*_(?:Swift_\w+|Foundation_\w+|__C_\w+|Dispatch_\w+'
    r'|ObjectiveC_\w+|[A-Z][A-Za-z0-9]*\w*)'
    r'|\b(?:Swift|Foundation|AppKit|CoreGraphics|QuartzCore|CoreFoundation|CoreAnimation)_'
    r'[A-Z]\w*_(?:allocating_init|init|append|bridge\w*|with\w*|_)|'
    r'\b(?:Swift|Foundation|CoreGraphics|CoreFoundation)_[A-Za-z0-9]+_[a-z]\w*'
    r'|\b[A-Za-z]\w*___[A-Za-z]\w*')
RUNTIME_LOWERING = re.compile(
    r'\bobjc_(?:msgSend\w*|opt_self|opt_class|allocWithZone|alloc_init|alloc'
    r'|retainAutoreleasedReturnValue|retain|release|autoreleasePool\w*)\s*\(')
LONG_SYMBOL = re.compile(
    r'direct_field_offset_for_|\btype_metadata_for_|'
    r'\blazy_protocol_witness_table_accessor_for_|\bpartial_apply_forwarder_for_|'
    r'\bdispatch_thunk_of_|\b_protocol_conformance_')
RAW_SWIFT_DISPLAY = re.compile(
    r'\b(?:Swift|Foundation|AppKit|CoreGraphics|QuartzCore|CoreFoundation|CoreAnimation|Dispatch)_[A-Za-z]\w*\b')

ISSUE_CATEGORIES = ('headname', 'receiver', 'inferred', 'lowering', 'extern', 'globals',
                    'opaque', 'ir-labels', 'unknown')


def first_matches(pattern, text, limit=3):
    found = []
    for match in pattern.finditer(text):
        value = match.group(0)
        if value not in found:
            found.append(value)
            if len(found) >= limit:
                break
    return found


def function_header(text):
    """The first non-struct, non-comment line that looks like a function
    (the signature line printed by the decompiler), for cross-slice diffs."""
    lines = strip_comments(text).splitlines()
    in_struct = False
    for line in lines:
        stripped = line.strip()
        if stripped.startswith('struct '):
            in_struct = True
            continue
        if in_struct:
            if stripped.startswith('}'):
                in_struct = False
            continue
        if re.search(r'\bmain\s*\(|[A-Za-z_$][\w$.:<>]*\s*\w*\s*\(', line) and '{' in line:
            return stripped[:220]
    return ''


def _entry(count, lines, examples, line_hits):
    """Issue record: occurrences, distinct source lines and bounded examples."""
    return {'count': count, 'lines': lines, 'examples': examples[:4], 'line_hits': line_hits[:4]}


def _lines_matching(lines, predicate):
    for index, line in enumerate(lines, 1):
        if predicate(line):
            yield index, line.strip()


def review_method(text):
    """Per-category issue counts and examples for one function's text.

    Counts are occurrences; `lines` is the number of distinct output lines
    that carry the category; `line_hits` are the first line numbers so a
    finding can be located in the pseudocode. Comments are stripped before
    matching, so remarks that merely name a symbol are not findings.
    """
    issues = {}
    code = strip_comments(text)
    lines = code.splitlines()

    def add(category, count, line_hits, examples):
        issues[category] = _entry(count, len(line_hits), examples, line_hits)

    # headname: raw symbol spellings printed in name positions.
    hits, count, examples, seen = [], 0, [], set()
    for index, line in enumerate(lines, 1):
        matches = []
        for pattern in (RAW_SWIFT_NAME, RAW_SWIFT_DISPLAY, NAMED_FILE_PRIVATE,
                        re.compile(r'type_metadata_accessor_for_\w*')):
            for match in pattern.finditer(line):
                value = match.group(0)
                if value not in seen:
                    seen.add(value)
                    examples.append(value)
                matches.append(value)
        if matches:
            hits.append(index)
            count += len(matches)
    if count:
        add('headname', count, hits, examples)

    hits = [i for i, _ in _lines_matching(lines, lambda l: 'receiver class unknown' in l)]
    if hits:
        add('receiver', sum(l.count('receiver class unknown') for l in lines), hits,
            first_matches(re.compile(r'objc_msgSend\w*\([^;]*?receiver class unknown'), code))

    hits = [i for i, _ in _lines_matching(lines, lambda l: 'arguments inferred' in l)]
    if hits:
        add('inferred', sum(l.count('arguments inferred') for l in lines), hits, [])

    hits, count, examples = [], 0, []
    for index, line in enumerate(lines, 1):
        found = RUNTIME_LOWERING.findall(line)
        if found:
            hits.append(index)
            count += len(found)
            for name in found:
                if name not in examples:
                    examples.append(name)
    if count:
        add('lowering', count, hits, examples)

    header = next((i for i, line in enumerate(lines) if '{' in line), None)
    if header is not None:
        inside = [(i + 1, line.strip()) for i, line in enumerate(lines) if i > header
                  and re.match(r'^\s*extern\b', line)]
        if inside:
            add('extern', len(inside),
                [i for i, _ in inside], [line for _, line in inside])

    hits, count, examples = [], 0, []
    for index, line in enumerate(lines, 1):
        found = [m.group(0) for m in re.finditer(r'\bg_[0-9a-fA-F]{4,}\b', line)]
        if found:
            hits.append(index)
            count += len(found)
            for value in found:
                if value not in examples:
                    examples.append(value)
    if count:
        add('globals', count, hits, examples)

    hits = [i for i, _ in _lines_matching(lines, lambda l: '__opaque(' in l)]
    if hits:
        add('opaque', sum(l.count('__opaque(') for l in lines), hits, [])

    hits, count, examples, seen = [], 0, [], set()
    for index, line in enumerate(lines, 1):
        found = []
        for pattern in (LONG_SYMBOL, RAW_SWIFT_DISPLAY):
            found += [m.group(0) for m in pattern.finditer(line)]
        call_names = []
        for match in CALL_NAME.finditer(line):
            name = match.group('name')
            if _looks_concatenated(name):
                found.append(name)
                call_names.append(name)
        found = [value for value in found if value]
        if found:
            hits.append(index)
            count += len(found)
            for value in found:
                if value not in seen:
                    seen.add(value)
                    examples.append(value)
    if count:
        add('ir-labels', count, hits, examples)
    return issues


# ----------------------------------------------------------------------------
# Swift-style metrics (separate report; see module docstring)
# ----------------------------------------------------------------------------

SWIFT_RUNTIME = re.compile(
    r'\bswift_(?:bridgeObjectRetain|bridgeObjectRelease|retain|retain_n|release|release_n'
    r'|beginAccess|endAccess|isUniquelyReferenced_nonNull_native|isUniquelyReferenced\w*'
    r'|allocObject|unknownObjectWeakInit|unknownObjectWeakAssign|initStaticObject|once)\s*\('
    r'|(?<![\w$])__trap\s*\(')
C_TYPES = re.compile(
    r'\b(?:u?int(?:8|16|32|64|128)_t|size_t|ssize_t|ptrdiff_t|uintptr_t|intptr_t'
    r'|__int128|unsigned\s+int|unsigned\s+long|unsigned\s+char|long\s+long)\b')
STRUCT_S = re.compile(r'\bstruct\s+s_[0-9a-fA-F]+_\d+\b')
C_CASTS = re.compile(
    r'\(\s*(?:u?int(?:8|16|32|64|128)_t|struct\s+s_[0-9a-fA-F]+_\d+|size_t|void|char|long)'
    r'\s*\*+\s*\)')
RESULT_REGISTER = re.compile(r'\b__result_[a-z0-9_]+\s*\(\s*\)')
FIELD_OFFSET = re.compile(r'\bdirect_field_offset_for_\w*')
METADATA = re.compile(r'\btype_metadata_(?:accessor_)?for_\w*')
RAW_STDLIB = re.compile(r'(?<![\w$])_[sS]s[A-Za-z0-9_$]+')
RAW_STDLIB_APP = re.compile(r'_[sS]\d')
OPAQUE_MARK = re.compile(r'__opaque\(|instruction semantics are not implemented')
SWIFT_INFERRED = re.compile(r'arguments inferred')
BIG_HEX = re.compile(r'\b0x[0-9a-fA-F]{12,}\b')
IDENT = re.compile(r'(?<![\w$])[A-Za-z_$][A-Za-z0-9_$]{40,}')
SELF_FIELD = re.compile(r'\bself\.[A-Za-z_]\w*')
LET_VAR = re.compile(r'(?<![\w$])(?:let|var)\s+[A-Za-z_]\w*\s*(?::[^=;{]+)?=')
FUNC_HEADER = re.compile(r'^\s*(?:@\w+\s+)*func\s+[A-Za-z_]\w*')

# (key, label, pattern or 'special'): occurrence counts
STYLE_METRICS = (
    ('c_types', C_TYPES), ('struct_s', STRUCT_S), ('c_casts', C_CASTS),
    ('result_register', RESULT_REGISTER), ('swift_runtime', SWIFT_RUNTIME),
    ('self_fields', SELF_FIELD), ('field_offset', FIELD_OFFSET), ('metadata', METADATA),
    ('raw_stdlib', RAW_STDLIB), ('opaque', OPAQUE_MARK), ('inferred', SWIFT_INFERRED),
    ('raw_strings', BIG_HEX), ('let_var', LET_VAR),
)
# Share of Swift methods that satisfy each property (higher is better).
STYLE_PROPERTIES = (
    ('func_header', 'signature line is `func <Swift name>(`'),
    ('let_or_var_locals', 'at least one `let`/`var` local (or none when there are no locals)'),
    ('no_c_types', 'c_types == 0'),
    ('no_c_casts', 'c_casts == 0'),
    ('no_results_register', 'result_register == 0'),
    ('no_swift_runtime', 'swift_runtime == 0'),
    ('no_field_offset', 'field_offset == 0'),
    ('no_metadata', 'metadata == 0'),
    ('no_raw_stdlib', 'raw_stdlib == 0'),
    ('no_inferred', 'inferred == 0'),
    ('no_raw_strings', 'raw_strings == 0'),
    ('self_fields_used', 'self_fields > 0 or field_offset == 0 (no field access left as offsets)'),
    ('short_ids', 'long_ids == 0'),
)


def signature_line(lines):
    """First code line that is not a type declaration or file-scope extern."""
    in_struct = False
    for line in lines:
        stripped = line.strip()
        if not stripped:
            continue
        if in_struct:
            if stripped.startswith('}'):
                in_struct = False
            continue
        if stripped.startswith('struct '):
            in_struct = not stripped.endswith(';')
            continue
        if stripped.startswith(('typedef ', 'extern ', '//')):
            continue
        return stripped
    return ''


def swift_style_metrics(text):
    """Swift-style metric counts for one decompiled function (comment-free)."""
    code = strip_comments(text)
    lines = code.splitlines()
    metrics = {'lines': len(lines)}
    for key, pattern in STYLE_METRICS:
        metrics[key] = len(pattern.findall(code))
    metrics['long_ids'] = len(IDENT.findall(SWIFT_RUNTIME.sub(' ', code)))
    metrics['self_fields'] = len(set(SELF_FIELD.findall(code)))
    header = signature_line(lines)
    metrics['header'] = header[:160]
    metrics['swift_header'] = bool(FUNC_HEADER.match(header))
    properties = {
        'func_header': metrics['swift_header'],
        'let_or_var_locals': metrics['let_var'] > 0 or metrics['c_types'] == 0,
        'no_c_types': metrics['c_types'] == 0,
        'no_c_casts': metrics['c_casts'] == 0,
        'no_results_register': metrics['result_register'] == 0,
        'no_swift_runtime': metrics['swift_runtime'] == 0,
        'no_field_offset': metrics['field_offset'] == 0,
        'no_metadata': metrics['metadata'] == 0,
        'no_raw_stdlib': metrics['raw_stdlib'] == 0,
        'no_inferred': metrics['inferred'] == 0,
        'no_raw_strings': metrics['raw_strings'] == 0,
        'self_fields_used': metrics['self_fields'] > 0 or metrics['field_offset'] == 0,
        'short_ids': metrics['long_ids'] == 0,
    }
    metrics['properties'] = properties
    metrics['property_score'] = sum(1 for value in properties.values() if value)
    metrics['property_total'] = len(properties)
    return metrics


def is_swift_defined(symbol, demangled=''):
    """Whether the symbol names a Swift function/method (not an @objc thunk)."""
    if re.search(r'FTo(?:Tm|Too|Tf\w*)?$|FTO$', symbol):
        return False
    if symbol.startswith(('_$s', '_$S', '$s', '$S')):
        return True
    return 'type metadata constructor' in (demangled or '')


def style_summary(records):
    """Per-slice Swift-style counts over the Swift-defined reviewed methods."""
    rows = [row for row in records if row.get('style')]
    summary = {'swift_methods': len(rows), 'totals': collections.Counter(),
               'properties': collections.Counter(), 'property_score': 0,
               'property_max': rows[0]['style']['property_total'] * len(rows) if rows else 0,
               'max_value': collections.Counter()}
    for row in rows:
        style = row['style']
        for key, _ in STYLE_METRICS + (('long_ids', None), ('lines', None)):
            summary['totals'][key] += style[key]
            summary['max_value'][key] = max(summary['max_value'][key], style[key])
        for key, _ in STYLE_PROPERTIES:
            if style['properties'].get(key):
                summary['properties'][key] += 1
        summary['property_score'] += style['property_score']
    return summary


def print_style_summary(summary):
    count = summary['swift_methods']
    if not count:
        print('swift-style: no Swift-defined methods in this sample')
        return
    score, maximum = summary['property_score'], summary['property_max']
    print(f'swift-style ({count} Swift methods): properties met {score}/{maximum} '
          f'({100.0 * score / maximum:.1f}%)')
    parts = [f'{key}={summary["properties"][key]}/{count}' for key, _ in STYLE_PROPERTIES]
    print('  properties: ' + ', '.join(parts))
    totals = summary['totals']
    means = ', '.join(f'{key}={totals[key]} (max {summary["max_value"][key]})'
                      for key, _ in STYLE_METRICS + (('long_ids', None),))
    print(f'  occurrences: {means}; lines={totals["lines"]}')
    for row in summary.get('rows', []):
        print_style_row(row)


def print_style_row(row):
    style = row['style']
    met = ', '.join(f'{key}={"yes" if style["properties"].get(key) else "no"}'
                    for key, _ in STYLE_PROPERTIES if not style['properties'].get(key)) or 'all met'
    values = ', '.join(f'{key}={style[key]}' for key, _ in STYLE_METRICS
                       + (('long_ids', None), ('lines', None)))
    pretty = f' = {row["pretty"]}' if row.get('pretty') else ''
    print(f'  style {row["symbol"]}{pretty} [{row["kind"]}]')
    print(f'      header: {style["header"]}')
    print(f'      {values}')
    print(f'      met {style["property_score"]}/{style["property_total"]}; unmet: {met}')


CALL_NAME = re.compile(r'(?<![\w&.])(?P<name>[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*)\s*\(')


def _looks_concatenated(name):
    """Whether a call-position name is an unreadable concatenated spelling."""
    if name.startswith(('swift_', 'objc_', 'dispatch_', 'os_', 'pthread_', 'std::')):
        return False
    if re.search(r'in__[0-9A-Fc-f]{8,}', name):
        return True
    parts = name.split('_')
    if len(parts) >= 4 and any(p in ('Swift', 'Foundation', 'AppKit', 'ObjectiveC',
                                      'CoreGraphics', 'Dispatch', 'QuartzCore',
                                      'CoreFoundation', 'CoreAnimation') for p in parts):
        return True
    if any(part.startswith('__C_') for part in parts):
        return True
    if len(parts) >= 3 and any(part.endswith(('LL', 'Wz', 'WF', 'WV', 'Wv', 'Ma', 'Mr',
                                               'Mn', 'MF', 'MU')) for part in parts):
        return True
    return False


def method_kind(symbol, demangled):
    if symbol.endswith('FTo') or demangled.startswith('@objc'):
        return 'objc-thunk'
    if symbol.startswith('_$s') or '_$s' in symbol:
        if ' in _' in demangled:
            return 'swift-private'
        return 'swift'
    return 'other'


def symbol_table(binary, arch):
    """(address, symbol) rows from the image's own symbol table, per slice."""
    args = ['xcrun', 'nm', '-nU']
    if arch not in (None, ''):
        args += ['-arch', arch]
    args += [str(binary)]
    result = subprocess.run(args, capture_output=True, text=True, timeout=120)
    rows = []
    if result.returncode != 0:
        return rows
    for line in result.stdout.splitlines():
        parts = line.split()
        if len(parts) < 3 or len(parts[0]) < 8:
            continue
        symbol_type, name = parts[1], parts[2]
        if symbol_type.lower() not in ('t', 'w'):
            continue
        rows.append((parts[0].lower(), name))
    return rows


def section_bounds(binary, arch):
    """(vmaddr, size) of the __TEXT,__text section for one slice, if readable."""
    args = ['xcrun', 'otool', '-l']
    if arch not in (None, ''):
        args += ['-arch', arch]
    args += [str(binary)]
    result = subprocess.run(args, capture_output=True, text=True, timeout=120)
    if result.returncode != 0:
        return None
    in_section = False
    address = size = None
    for line in result.stdout.splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[0] == 'sectname' and parts[1] == '__text':
            in_section = True
            continue
        if in_section and len(parts) >= 2 and parts[0] in ('addr', 'size'):
            value = int(parts[1], 0)
            if parts[0] == 'addr':
                address = value
            else:
                size = value
            if address is not None and size is not None:
                return address, size
        elif in_section and line.startswith('Section'):
            in_section = False
    return (address, size) if address is not None and size is not None else None


def demangle_batch(symbols):
    """Demangle Swift symbols in bounded batches; returns dict raw -> pretty."""
    result = {}
    symbols = [s for s in dict.fromkeys(symbols) if s.startswith('_$s') or s.startswith('_$S')]
    for start in range(0, len(symbols), 32):
        batch = symbols[start:start + 32]
        done = subprocess.run(['xcrun', 'swift-demangle', '--compact', '--no-sugar', '--', *batch],
                              capture_output=True, text=True, timeout=120)
        for raw, line in zip(batch, done.stdout.splitlines()):
            line = line.strip()
            if line and line != raw and '---' not in line and '<<invalid' not in line:
                result[raw] = line
    return result


def pick_sample(rows, demangled, limit, patterns=(), text_start=0, text_end=1 << 64):
    """Choose a deterministic, representative sample of methods.

    Ranked by kind (Objective-C method thunks, Swift methods, file-private
    Swift methods, plain Objective-C methods), then in table order. A quota
    per kind is at most half the sample quota and otherwise the floor of its
    size; each bucket is drawn by an even stride so later iterations do not
    drift toward the lowest addresses. Every symbol matching one of the
    review `patterns` is added when present, and `builtin_accessor(posix_spawn,
    deinit)` functions (objc_msgSend$ / objc_opt_ helpers in libSystem) are
    excluded from the random sample unless matched by a pattern.
    """
    ranked = []
    for address, name in rows:
        if address and not (text_start <= int(address, 16) < text_end):
            continue
        pretty = demangled.get(name, '')
        kind = method_kind(name, pretty)
        if name.startswith('_$s') or name.startswith('_$S'):
            if not (name.endswith('F') or name.endswith('FTo')):
                continue  # metadata, descriptors, accessors: not methods
            ranked.append((kind, address, name, pretty))
        elif name.startswith('-[', 0) or name.startswith('+[', 0):
            ranked.append(('objc', address, name, name))
    if not ranked:
        return []
    order = {'objc-thunk': 0, 'swift': 1, 'swift-private': 2, 'objc': 3}
    patterns = tuple(patterns)
    available = []
    for row in ranked:
        if any(p in row[2] for p in patterns):
            continue  # added explicitly below, never from the random sample
        available.append(row)
    picked = []
    taken = set()
    buckets = collections.defaultdict(list)
    for row in available:
        buckets[row[0]].append(row)
    quota = max(1, limit)
    each = max(1, min(quota // len(buckets) if buckets else quota, quota // 2))
    overflow = []
    for kind in sorted(buckets, key=lambda k: order.get(k, 9)):
        bucket = buckets[kind]
        if len(bucket) <= each:
            drawn = bucket
        else:
            stride = max(1, len(bucket) // each)
            drawn = bucket[::stride][:each]
            overflow.extend(row for row in bucket if row not in drawn)
        for row in drawn:
            if len(picked) < quota and row[1] not in taken:
                picked.append(row)
                taken.add(row[1])
    remaining = quota - len(picked)
    if overflow and remaining > 0:
        stride = max(1, len(overflow) // remaining)
        for row in overflow[::stride]:
            if len(picked) >= quota:
                break
            if row[1] not in taken:
                picked.append(row)
                taken.add(row[1])
    picked.sort(key=lambda row: int(row[1], 16))
    for pattern in patterns:
        for kind, address, name, pretty in ranked:
            if pattern in name or pattern in pretty:
                if address not in taken:
                    picked.append((kind, address, name, pretty))
                    taken.add(address)
                break
    return picked


def exported_names(binary, arch):
    """Export names from the image's own export table (top-level functions)."""
    args = ['xcrun', 'dyld_info', '-exports']
    if arch not in (None, ''):
        args = ['xcrun', 'dyld_info', '-arch', arch, '-exports']
    args.append(str(binary))
    result = subprocess.run(args, capture_output=True, text=True, timeout=120)
    names = []
    if result.returncode != 0:
        return names
    for line in result.stdout.splitlines():
        parts = line.split()
        if len(parts) == 2 and parts[0].startswith('0x') and not parts[1].startswith('_$'):
            names.append(parts[1])
    return names


def decompile(engine, binary, symbol, store, image=None, budget_ms=60000):
    command = [str(engine), 'decompile', str(binary), symbol, '--store', str(store),
               '--budget-ms', str(budget_ms), '--detail', 'full']
    if image is not None:
        command += ['--image', str(image)]
    last = None
    for _ in range(4):
        result = subprocess.run(command, capture_output=True, text=True, timeout=240)
        if result.returncode != 0:
            try:
                message = json.loads(result.stdout or '{}').get('message') or result.stderr.strip()
            except json.JSONDecodeError:
                message = (result.stderr or result.stdout).strip() or f'exit {result.returncode}'
            return {'_error': message}
        try:
            last = json.loads(result.stdout)
        except json.JSONDecodeError:
            return {'_error': 'non-JSON response: ' + result.stdout[:400]}
        if last.get('status') != 'preparing':
            return last
    last['_error'] = 'still preparing after repeated calls'
    return last


def decompile_kind(engine, binary, label, store, image, delegate_class, budget_ms, show,
                   expected_arch=None, style_row=None):
    """Run and check `main`; returns failure count and the JSON row.

    A universal slice must report the expected architecture in its selection
    record; a thin binary is analyzed without `--image` and must not report a
    slice selection.
    """
    result = decompile(engine, binary, label, store, image=image, budget_ms=budget_ms)
    text = result.get('pseudocode') or ''
    selection = result.get('image_selection') or {}
    checks = []
    if result.get('_error'):
        checks.append(('decompile succeeded', False, result['_error']))
    else:
        if image is not None:
            checks.append(('slice architecture matches requested',
                           selection.get('architecture') == expected_arch,
                           f"expected {expected_arch}, got {selection.get('architecture')}"))
        elif selection:
            checks.append(('thin binary analyzed without a slice selector', False, str(selection)))
        checks.append(('decompile complete', result.get('complete_text') is True,
                       repr(result.get('status'))))
        checks += main_source_checks(text, delegate_class)
    failed = [item for item in checks if not item[1]]
    status = 'pass' if not failed else 'FAIL'
    print(f'[{status}] main{"" if image is None else " --image %d" % image}: '
          f'{len(checks) - len(failed)}/{len(checks)} checks')
    for name, ok, detail in failed:
        extra = f' ({detail})' if detail else ''
        print(f'    - {name}{extra}')
    if show or failed:
        for line in text.splitlines():
            print('      ' + line)
    row = {'checks': [{'name': n, 'ok': ok, 'detail': d} for n, ok, d in checks],
           'status': result.get('status'), 'error': result.get('_error')}
    if style_row is not None and not result.get('_error'):
        # An entry point is not a Swift method; its style metrics are kept in
        # a separate key and never enter the Swift-method style summary.
        row['entry_style'] = swift_style_metrics(text)
    return len(failed), row


def report_methods(records, show, verbose=False):
    """Summarize per-method review rows. Prints and returns the summary."""
    counts = collections.Counter()
    occurrences = collections.Counter()
    per_kind = collections.defaultdict(collections.Counter)
    for row in records:
        kind = row['kind']
        for category, value in row['issues'].items():
            counts[category] += 1
            occurrences[category] += value['count']
            per_kind[kind][category] += 1
            if value.get('line_hits'):
                lines = row.get('_lines') or []
                row.setdefault('evidence', {})[category] = [
                    {'line': number, 'text': lines[number - 1].strip()[:200]}
                    for number in value['line_hits'][:2]
                    if 0 < number <= len(lines)
                ]
        if row.get('error'):
            counts['unknown'] += 1
            per_kind[kind]['unknown'] += 1
    shown = ', '.join(f'{c}={counts[c]} methods/{occurrences.get(c, 0)} occurrences'
                      for c in ISSUE_CATEGORIES if counts[c]) or 'no issues'
    print(f'methods reviewed: {len(records)}; rows with a category: {shown}')
    kinds = sorted(per_kind)
    if kinds:
        print('  by kind: ' + '; '.join(
            f'{kind}: ' + ', '.join(f'{c}={per_kind[kind][c]}'
                                    for c in ISSUE_CATEGORIES if per_kind[kind][c])
            for kind in kinds))
    scored = sorted(records, key=lambda r: (-sum(v['count'] for v in r['issues'].values()), r['symbol']))
    limit = len(scored) if verbose else 12
    for row in scored[:limit]:
        if not row['issues'] and not row.get('error'):
            break
        detail = '; '.join(f'{c}×{v["count"]} ({v["lines"]} lines)'
                           + (f' {v["examples"][:2]}' if v['examples'] else '')
                           for c, v in row['issues'].items())
        if row.get('error'):
            detail += f'unknown: {row["error"]}'
        pretty = f' = {row["pretty"]}' if row.get('pretty') else ''
        print(f'  - {row["symbol"]}{pretty} [{row["kind"]}]: {detail}')
    if show:
        for row in records:
            print(f'--- {row["symbol"]} [{row["kind"]}] ---')
            for line in row['pseudocode'].splitlines()[:120]:
                print('  ' + line)
    return {'methods': len(records), 'rows_with_issue': dict(counts),
            'occurrences': dict(occurrences),
            'by_kind': {k: dict(v) for k, v in per_kind.items()}}


def compare_slices(report):
    """Cross-slice differences for methods present in more than one slice."""
    slices = report['slices']
    if len(slices) < 2:
        return
    by_symbol = []
    for slice_record in slices:
        by_symbol.append({row['symbol']: row for row in slice_record.get('methods', [])})
    common = set(by_symbol[0])
    for table in by_symbol[1:]:
        common &= set(table)
    print(f'cross-slice: {len(common)} methods present in every reviewed slice')
    flagged = 0
    for symbol in sorted(common):
        rows = [table[symbol] for table in by_symbol]
        headers = [row.get('header', '') for row in rows]
        statuses = [row.get('status') for row in rows]
        totals = [row.get('total', 0) for row in rows]
        if len(set(statuses)) > 1 or len(set(headers)) > 1:
            flagged += 1
            labels = '/'.join(f'{slice_record["arch"]}' for slice_record in slices)
            print(f'  - slice difference {labels}: {symbol}')
            for record, header, status, total in zip(slices, headers, statuses, totals):
                print(f'      {record["arch"]}: status={status} issues={total} header={header}')
    if not flagged:
        print('  no signature/status differences between slices')




def resolve_binary(path):
    if path.is_dir():
        info = path / 'Contents' / 'Info.plist'
        if info.is_file():
            with info.open('rb') as handle:
                executable = plistlib.load(handle).get('CFBundleExecutable')
            if executable:
                candidate = path / 'Contents' / 'MacOS' / executable
                if candidate.is_file():
                    return candidate
        macos = path / 'Contents' / 'MacOS'
        candidates = [item for item in macos.iterdir()
                      if item.is_file() and os.access(item, os.X_OK)] \
            if macos.is_dir() else []
        if len(candidates) == 1:
            return candidates[0]
        raise SystemExit(f'cannot resolve executable in bundle: {path}')
    return path


def lipo_arches(binary):
    result = subprocess.run(['xcrun', 'lipo', '-archs', str(binary)],
                            capture_output=True, text=True, timeout=60)
    if result.returncode != 0:
        return []
    return result.stdout.split()


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--engine', type=Path, default=os.environ.get('ZWORD_ENGINE'))
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--app', type=Path, help='application bundle to read statically')
    target.add_argument('--binary', type=Path, help='executable file to read statically')
    parser.add_argument('--delegate-class', default=DEFAULT_DELEGATE,
                        help='delegate class name for the main gate (default: AppDelegate)')
    parser.add_argument('--samples', type=int, default=48,
                        help='number of non-main methods to review per slice (default 48; 0 = main only)')
    parser.add_argument('--pattern', action='append', default=[],
                        help='symbol text that must be reviewed when present (repeatable; '
                             'not stored defaults)')
    parser.add_argument('--exports', action='store_true',
                        help='also review exported functions (e.g. inlined setup/top-level code)')
    parser.add_argument('--builtin-accessor', action='append', default=[],
                        help='builtin libSystem selector helper excluded from the random sample '
                             'unless matched by --pattern (e.g. posix_spawn, deinit; repeatable)')
    parser.add_argument('--all', action='store_true',
                        help='review every method-like symbol in each slice (ignore --samples)')
    parser.add_argument('--store', type=Path, help='store directory (default: temporary, removed)')
    parser.add_argument('--budget-ms', type=int, default=60000)
    parser.add_argument('--json', type=Path, help='write full per-method report as JSON')
    parser.add_argument('--show', action='store_true', help='print pseudocode for every reviewed item')
    parser.add_argument('--allow-single-slice', action='store_true')
    parser.add_argument('--focus', action='append', default=[],
                        help='also decompile the function at this slice address in every slice '
                             'and print its Swift-style metrics (repeatable; the low bits of a '
                             'base-0x100000000 address such as 0x10000aed0 also match; does not '
                             'change the sample or the exit status)')
    parser.add_argument('--symbol', action='append', default=[],
                        help='like --focus, selecting symbols whose name or demangled name '
                             'contains this text (repeatable)')
    parser.add_argument('--strict-methods', action='store_true',
                        help='count general-method findings toward the exit status '
                             '(default: main gate only; findings still reported)')
    args = parser.parse_args()
    if not __debug__:
        parser.error('assertions must be enabled')
    if args.engine is None:
        parser.error('--engine or ZWORD_ENGINE is required')
    engine = args.engine.resolve()
    if not engine.is_file():
        parser.error(f'engine not found: {engine}')

    binary = resolve_binary(args.app if args.app is not None else args.binary).resolve()
    if not binary.is_file():
        parser.error(f'binary not found: {binary}')
    arches = lipo_arches(binary)
    if len(arches) > 1:
        missing = {'x86_64', 'arm64'} - set(arches)
        if missing and not args.allow_single_slice:
            print(f'[FAIL] universal binary is missing slices: {sorted(missing)} (found {arches})')
            return 1
    elif not args.allow_single_slice:
        print(f'[FAIL] expected universal x86_64+arm64 binary; found {arches or "no lipo slices"} '
              f'(use --allow-single-slice for a thin binary or pass --app)')
        return 1

    slices = [(index, arch) for index, arch in enumerate(arches)] if len(arches) > 1 \
        else [(None, arches[0] if arches else 'unknown')]
    failures = 0
    main_failures = 0
    method_failures = 0
    report = {'binary_arches': arches, 'slices': []}
    focus_rows = []
    temp_parent = '/private/tmp' if os.path.isdir('/private/tmp') else None
    with tempfile.TemporaryDirectory(prefix='zword-objc-main-check-', dir=temp_parent) as tmp:
        store = args.store.resolve() if args.store is not None else Path(tmp) / 'store'
        store.mkdir(parents=True, exist_ok=True)
        store.chmod(0o700)
        for index, arch in slices:
            print(f'=== slice {index if index is not None else "-"} ({arch}) ===')
            slice_record = {'image': index, 'arch': arch, 'main': None, 'methods': []}
            slice_failures, main_row = decompile_kind(
                engine, binary, 'main', store, index, args.delegate_class,
                args.budget_ms, args.show, expected_arch=arch, style_row=True)
            failures += slice_failures
            main_failures += slice_failures
            slice_record['main'] = main_row
            if args.samples > 0:
                rows = symbol_table(binary, arch if len(arches) > 1 else None)
                bounds = section_bounds(binary, arch if len(arches) > 1 else None)
                if bounds is not None:
                    rows = [row for row in rows
                            if row[0] and bounds[0] <= int(row[0], 16) < bounds[0] + bounds[1]]
                if not args.exports:
                    rows = [row for row in rows if not row[1].startswith('_objc_msgSend$')
                            and not row[1].startswith('_objc_opt_') and row[1] != '_main']
                else:
                    rows = [row for row in rows if row[1] != '_main']
                excluded_accessors = set(args.builtin_accessor)
                if excluded_accessors:
                    rows = [row for row in rows
                            if not (row[1].startswith('_objc_msgSend$')
                                    and row[1][len('_objc_msgSend$'):] in excluded_accessors)
                            and not (row[1].startswith('_objc_opt_')
                                     and row[1][len('_objc_opt_'):] in excluded_accessors)]
                if args.exports:
                    exported = set(exported_names(binary, arch if len(arches) > 1 else None))
                    seen_names = {name for _, name in rows}
                    rows = rows + [(address, name) for address, name in rows
                                   if (name in exported or name.lstrip('_') in exported)
                                   and name not in seen_names]
                    for name in sorted(exported):
                        if name in seen_names or not name.startswith(('_',)):
                            continue
                        if name.lstrip('_') in seen_names:
                            continue
                        rows.append(('', name))
                demangled = demangle_batch([name for _, name in rows])
                picked = pick_sample(rows, demangled, 0 if args.all else args.samples,
                                     tuple(args.pattern))
                # --symbol selects the first matching symbol in table order;
                # focus rows below take the table address of that symbol.
                focus_symbols = {}
                for needle in args.symbol:
                    for kind, address, symbol, pretty in picked:
                        if needle in symbol or needle in pretty:
                            focus_symbols.setdefault(needle, (address, symbol))
                            break
                records = []
                for kind, address, symbol, pretty in picked:
                    result = decompile(engine, binary, symbol, store, image=index,
                                       budget_ms=args.budget_ms)
                    if result.get('_error'):
                        row = {'symbol': symbol, 'pretty': pretty, 'address': address,
                               'kind': kind, 'issues': {}, 'error': result['_error'],
                               'pseudocode': ''}
                        method_failures += 1
                    else:
                        text = result.get('pseudocode') or ''
                        issues = review_method(text)
                        row = {'symbol': symbol, 'pretty': pretty, 'address': address,
                               'kind': kind, 'issues': issues,
                               '_lines': text.splitlines(),
                               'header': function_header(text),
                               'total': sum(v['count'] for v in issues.values()),
                               'status': result.get('status'),
                               'analysis_status': result.get('analysis_status'),
                               'lines': (result.get('decompilation') or {}).get('line_count'),
                               'pseudocode': text}
                        if is_swift_defined(symbol, pretty):
                            row['swift'] = True
                            row['style'] = swift_style_metrics(text)
                        if result.get('status') not in ('complete', 'partial', 'ok'):
                            method_failures += 1
                    records.append(row)
                summary = report_methods(records, args.show, verbose=args.all or bool(args.pattern))
                style = style_summary(records)
                style['rows'] = [row for row in records if row.get('style')]
                if style['swift_methods']:
                    print_style_summary(style)
                style['rows'] = []
                for record in records:
                    record.pop('_lines', None)
                    record.pop('pseudocode', None) if args.json is None else None
                slice_record['methods'] = records
                slice_record['summary'] = summary
                slice_record['swift_style'] = {k: (dict(v) if isinstance(v, collections.Counter) else v)
                                              for k, v in style.items() if k != 'rows'}
                # Focus functions: explicit addresses or symbols, always run.
                # `--focus` is an exact slice address (matched against the
                # symbol table, then decompiled by address); `--symbol` takes
                # the first table symbol, in address order, whose name or
                # demangled name contains the text. Rows already reviewed in
                # the sample are not repeated.
                picked_focus = []
                seen_focus = set()
                base = bounds[0] if bounds else 0
                for address in args.focus:
                    form = format(int(address, 16), 'x')
                    absolute = format(int(address, 16) + base, 'x')
                    matched = None
                    for row_address, name in rows:
                        if row_address and row_address.lower().lstrip('0') in (
                                form.lstrip('0'), absolute.lstrip('0')):
                            matched = (row_address, name)
                            break
                    if matched is not None:
                        picked_focus.append(matched)
                        seen_focus.add(matched[1])
                    else:
                        picked_focus.append((form, address))
                for needle in args.symbol:
                    chosen = focus_symbols.get(needle)
                    if chosen and chosen[1] not in seen_focus:
                        picked_focus.append(chosen)
                        seen_focus.add(chosen[1])
                sampled_addresses = {row.get('address') for row in records}
                for address, target in picked_focus:
                    if target in sampled_addresses or target in {r['symbol'] for r in records}:
                        continue
                    result = decompile(engine, binary, target, store, image=index,
                                       budget_ms=args.budget_ms)
                    if result.get('_error'):
                        row = {'symbol': target, 'pretty': '', 'address': address,
                               'kind': 'focus', 'error': result['_error']}
                    else:
                        focus_text = result.get('pseudocode') or ''
                        function = result.get('function') or {}
                        row = {'symbol': function.get('name') or target,
                               'pretty': function.get('demangled', ''),
                               'address': address, 'kind': 'focus',
                               'status': result.get('status'),
                               'analysis_status': result.get('analysis_status'),
                               'style': swift_style_metrics(focus_text),
                               'header': function_header(focus_text),
                               'lines': (result.get('decompilation') or {}).get('line_count')}
                        row['entry'] = row['symbol'].lstrip('_') == 'main'
                    row['arch'] = arch
                    focus_rows.append(row)
                    print(f'  --focus {arch} {target}:')
                    if row.get('error'):
                        print(f'      error: {row["error"]}')
                    else:
                        print_style_row(row)
                print(f'  main gate: {slice_failures} failed checks'
                      + (f' ({main_row["error"]})' if main_row.get('error') else '')
                      + f'; method rows with findings: '
                      f'{sum(1 for r in records if r["issues"] or r.get("error"))}/{len(records)}')
            print(f'  main gate: {slice_failures} failed checks'
                  + (f' ({main_row["error"]})' if main_row.get('error') else ''))
            slice_record['focus'] = [row for row in focus_rows if row['arch'] == arch]
            report['slices'].append(slice_record)
        if focus_rows:
            print(f'=== Swift-style focus totals ({len(focus_rows)} function rows) ===')
            styled_focus = [row for row in focus_rows if row.get('style') and not row.get('entry')]
            combined = {'swift_methods': len(styled_focus),
                        'totals': collections.Counter(), 'properties': collections.Counter(),
                        'property_score': 0,
                        'property_max': sum(row['style']['property_total']
                                            for row in styled_focus),
                        'max_value': collections.Counter(), 'rows': []}
            for row in styled_focus:
                style = row.get('style')
                if not style:
                    continue
                for key, _ in STYLE_METRICS + (('long_ids', None), ('lines', None)):
                    combined['totals'][key] += style[key]
                    combined['max_value'][key] = max(combined['max_value'][key], style[key])
                for key, _ in STYLE_PROPERTIES:
                    if style['properties'].get(key):
                        combined['properties'][key] += 1
                combined['property_score'] += style['property_score']
            print_style_summary(combined)
        print(f'slices: {len(slices)}; main gate failed checks: {main_failures}; '
              f'general-method rows with findings (informational unless --strict-methods): {method_failures}')
        if args.strict_methods:
            failures += method_failures
    compare_slices(report)
    if args.json is not None:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps(report, indent=2) + '\n')
        print(f'json report: {args.json}')
    return 1 if failures else 0


if __name__ == '__main__':
    sys.exit(main())
