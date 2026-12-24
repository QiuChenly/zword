#!/usr/bin/env python3
"""Check source-level AppKit main output on self-built fixtures. Static only.

Builds the fixture in this directory into a fresh output directory, then asks
a local zword CLI to decompile `main` in each architecture slice. The fixtures
are only read as data and are never executed.

The Swift fixture compiles top-level `NSApplication.shared` / delegate code to
the same compiler-generated startup pattern as a typed AppKit application:
objc_opt_self on the NSApplication class reference, sharedApplication, retain,
a store to a Swift global; the delegate metadata accessor, allocWithZone, init,
a store to another Swift global; then setDelegate: and run. The Objective-C
fixture uses direct class references, objc_alloc_init and an autorelease pool.
Each fixture also contains an ordinary arithmetic function as the negative
control: it must stay on the generic pseudocode path.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent

APP_EXTERN = re.compile(
    r'^extern\b[^;*]*\bNSApplication\s*\*(?:\s*const\s*)?\s*app\s*;')
DELEGATE_EXTERN = re.compile(
    r'^extern\b[^;*]*\b(?:FixtureApp\.)?FixtureDelegate\s*\*(?:\s*const\s*)?\s*delegate\s*;')
ALLOC_INIT = r'\[\[\s*(?:FixtureApp\.)?FixtureDelegate\s+alloc\s*\]\s*init\s*\]'


def run(*argv, timeout=300):
    result = subprocess.run([str(arg) for arg in argv], capture_output=True, text=True, timeout=timeout)
    if result.returncode != 0:
        raise RuntimeError(
            f'command failed ({result.returncode}): {" ".join(str(a) for a in argv)}\n'
            f'{result.stderr.strip() or result.stdout.strip()}')
    return result.stdout


def strip_comments(text):
    """Blank // and /* */ comments while keeping the line count."""
    def blank(match):
        return ''.join('\n' if char == '\n' else ' ' for char in match.group(0))
    text = re.sub(r'/\*.*?\*/', blank, text, flags=re.S)
    return '\n'.join(line.split('//', 1)[0] for line in text.splitlines())


def find_function(code, name=None):
    """Locate a function definition in comment-free code.

    `name` matches a whole identifier at the head of a signature: `main`,
    `plainAdd`, `FixtureApp_plainAdd_...`, `_objc_FixtureApp_AppDelegate_...`.
    Returns (header_start, open_brace, close_brace) character offsets into
    `code`, or None when no definition is found. Braces are matched by
    counting, so a one-line `int main(void) { return 0; }` is a complete
    definition and code outside it is not part of the body.
    """
    if name is None:
        pattern = re.compile(r'(?<![\w$])([A-Za-z_$][\w$]*)\s*\(')
        matches = [m for m in pattern.finditer(code) if m.group(1) != 'if'
                   and m.group(1) not in ('for', 'while', 'switch', 'return', 'sizeof')]
    else:
        pattern = re.compile(r'(?<![\w$])' + re.escape(name) + r'\s*\(')
        matches = list(pattern.finditer(code))
    for match in matches:
        # Find the closing parenthesis of the parameter list.
        depth = 0
        index = match.end() - 1
        while index < len(code):
            char = code[index]
            if char == '(':
                depth += 1
            elif char == ')':
                depth -= 1
                if depth == 0:
                    break
            index += 1
        else:
            continue
        # Signature ends at the next '{' after the parameter list; reject
        # declarations or calls that end with ';' first. A Swift `func`
        # signature may carry a return clause (`-> Int`) before the brace.
        cursor = index + 1
        while cursor < len(code) and code[cursor] in ' \t\r\n':
            cursor += 1
        if code.startswith('->', cursor):
            while cursor < len(code) and code[cursor] != '{':
                if code[cursor] in ';}\n':
                    break
                cursor += 1
        if cursor >= len(code) or code[cursor] != '{':
            continue
        depth = 0
        end = cursor
        while end < len(code):
            if code[end] == '{':
                depth += 1
            elif code[end] == '}':
                depth -= 1
                if depth == 0:
                    break
            end += 1
        if depth != 0:
            continue
        # Include the return type before the function name: the header starts
        # after the last statement, brace or preprocessor line boundary.
        boundary = max(code.rfind(';', 0, match.start()),
                       code.rfind('}', 0, match.start()),
                       code.rfind('{', 0, match.start()),
                       code.rfind('#', 0, match.start()))
        header_start = boundary + 1
        while header_start < match.start() and code[header_start] in ' \t\r\n':
            header_start += 1
        return header_start, cursor, end
    return None


def body_of(code, span):
    """The text strictly inside the function's braces."""
    return code[span[1] + 1:span[2]]


def file_scope(code, span):
    """Everything outside the matched function definition."""
    return code[:span[0]] + '\n' + code[span[2] + 1:]


def strip_type_decls(text):
    """Remove local `struct Name { ... };` declarations (with their bodies)."""
    out = []
    index = 0
    pattern = re.compile(r'\bstruct\s+[A-Za-z_]\w*\s*\{')
    while True:
        match = pattern.search(text, index)
        if match is None:
            out.append(text[index:])
            break
        out.append(text[index:match.start()])
        depth = 0
        cursor = match.end() - 1
        while cursor < len(text):
            if text[cursor] == '{':
                depth += 1
            elif text[cursor] == '}':
                depth -= 1
                if depth == 0:
                    break
            cursor += 1
        cursor += 1
        if cursor < len(text) and text[cursor] == ';':
            cursor += 1
        index = cursor
    return ''.join(out)


def residual_outside(code, span, allow_extern=()):
    """Non-whitespace code outside the matched function after removing local
    struct declarations and the allowed file-scope extern statements."""
    outside = file_scope(code, span)
    outside = strip_type_decls(outside)
    kept = []
    for line in outside.splitlines():
        if re.match(r'^\s*extern\b', line):
            if any(pattern.match(line.strip()) for pattern in allow_extern):
                continue
            kept.append(line)
        else:
            kept.append(line)
    return '\n'.join(kept).strip()


def shape(text, function_name='main'):
    """Return comment-free code, lines, the function span and externs.

    `span` is (header_start, open_brace, close_brace) for the function named
    `function_name`; when absent, all code is treated as bodyless. `externs`
    lists (line_index, line_text, inside_body) for every top-level `extern`
    statement line, using the matched function's body as the boundary.
    """
    code = strip_comments(text)
    span = find_function(code, function_name)
    lines = code.splitlines()
    externs = []
    if span is not None:
        body_start, body_end = span[1], span[2]
        offset = 0
        for index, line in enumerate(lines):
            line_start = offset
            offset += len(line) + 1
            if re.match(r'^\s*extern\b', line):
                line_end = line_start + len(line)
                inside = line_end > body_start and line_start < body_end
                externs.append((index, line.strip(), inside))
    else:
        externs = [(index, line.strip(), False) for index, line in enumerate(lines)
                   if re.match(r'^\s*extern\b', line)]
    return code, lines, span, externs


def swift_checks(text):
    checks = []

    def add(name, ok, detail=''):
        checks.append((name, bool(ok), detail))

    code, lines, span, externs = shape(text, 'main')
    add('main function definition present', span is not None)
    if span is None:
        return checks
    body = body_of(code, span)
    outside = file_scope(code, span)
    inside = [line for _, line, inside_body in externs if inside_body]
    before = [line for _, line, inside_body in externs if not inside_body]

    add('extern declarations at file scope',
        bool(before) and not inside and all(re.match(r'^extern\b', line) for line in before),
        'externs: ' + repr([line for _, line, _ in externs]))
    add('no extern inside main body', not inside, repr(inside))
    add('no extern outside main beyond the two globals',
        len(before) == 2, repr(before))
    add('app declared extern NSApplication * (single pointer)',
        any(APP_EXTERN.match(line) for line in before), repr(before))
    add('delegate declared extern FixtureDelegate * (single pointer)',
        any(DELEGATE_EXTERN.match(line) for line in before), repr(before))
    add('exactly the two typed Swift globals are extern', len(before) == 2, repr(before))
    residual = residual_outside(code, span, (APP_EXTERN, DELEGATE_EXTERN))
    add('no code outside main other than the two externs and type declarations',
        not residual, repr(residual[:160]))

    add('no synthetic g_<address> globals', not re.search(r'\bg_[0-9a-fA-F]{4,}\b', text))
    add('no mangled ___C_ names', '___C_' not in text)
    add('no type_metadata_accessor_for_ names', 'type_metadata_accessor_for_' not in text)
    add('no receiver class unknown', 'receiver class unknown' not in text)
    add('no arguments inferred annotation', 'arguments inferred' not in text)

    add('NSApplication sharedApplication message in main',
        bool(re.search(r'\[\s*NSApplication\s+sharedApplication\s*\]', body)))
    add('app assigned from sharedApplication in main',
        bool(re.search(r'\bapp\s*=\s*\[\s*NSApplication\s+sharedApplication\s*\]', body)))
    add('delegate alloc init message in main', bool(re.search(ALLOC_INIT, body)))
    add('delegate assigned from alloc init in main',
        bool(re.search(r'\bdelegate\s*=\s*' + ALLOC_INIT, body)))
    prop = re.search(r'\bapp\.delegate\s*=\s*delegate\b', body)
    setter = re.search(r'\[\s*app\s+setDelegate\s*:\s*delegate\s*\]', body)
    add('delegate property or setDelegate: assignment in main', bool(prop or setter),
        'property' if prop else ('setDelegate:' if setter else 'missing'))
    add('[app run] message in main', bool(re.search(r'\[\s*app\s+run\s*\]', body)))
    add('return 0; in main', bool(re.search(r'\breturn\s+0\s*;', body)))
    add('main body has no unrelated calls or extra statements',
        not re.search(r'\b(?:if|for|while|switch|goto)\b', body), repr(body.strip()[:120]))
    add('NSApplication type name', bool(re.search(r'\bNSApplication\b', body)))
    add('FixtureDelegate type name', bool(re.search(r'\b(?:FixtureApp\.)?FixtureDelegate\b', body)))
    lowered = re.search(
        r'\bobjc_(?:msgSend\w*|opt_self|opt_class|allocWithZone|alloc_init|alloc'
        r'|retainAutoreleasedReturnValue|retain|release|autoreleasePool\w*)\b', code)
    add('no runtime lowering in main', lowered is None, lowered.group(0) if lowered else '')
    return checks


def objc_checks(text):
    """Checks for the Objective-C fixture's main.

    The direct-class-reference Objective-C startup may stay on the generic
    pseudocode path (or be rendered source-level once the renderer covers it),
    so this accepts either form in the function body:

    * source-level: `[NSApplication sharedApplication]`, a FixtureDelegate
      alloc/init, `setDelegate:` or delegate property, `[app run]`; or
    * generic fallback: real `objc_msgSend` calls whose selector string
      literals are "sharedApplication", "setDelegate:" and "run", with an
      allocator call for FixtureDelegate.

    A body containing only `return 0;` with names in trailing comments fails:
    comments are stripped before the call checks, and the selectors must be
    string literals in code.
    """
    checks = []

    def add(name, ok, detail=''):
        checks.append((name, bool(ok), detail))

    code, lines, span, externs = shape(text, 'main')
    add('main function definition present', span is not None)
    if span is None:
        return checks
    body = body_of(code, span)
    inside = [line for _, line, inside_body in externs if inside_body]
    add('no extern inside main body', not inside, repr(inside))
    add('return 0; in main', bool(re.search(r'\breturn\s+0\s*;', body)))
    add('no receiver class unknown', 'receiver class unknown' not in text)
    add('no type_metadata_accessor_for_ names', 'type_metadata_accessor_for_' not in text)
    add('no synthetic g_<address> globals in main',
        not re.search(r'\bg_[0-9a-fA-F]{4,}\b', body))

    source_level = (bool(re.search(r'\[\s*NSApplication\s+sharedApplication\s*\]', body))
                    and bool(re.search(ALLOC_INIT, body))
                    and bool(re.search(r'\[\s*app\s+run\s*\]', body))
                    and bool(re.search(r'\bapp\.delegate\s*=\s*delegate\b|'
                                       r'\[\s*app\s+setDelegate\s*:\s*delegate\s*\]', body)))
    generic = (bool(re.search(r'\bobjc_msgSend\w*\s*\(', body))
               and '"sharedApplication"' in body
               and '"setDelegate:"' in body
               and '"run"' in body
               and bool(re.search(r'\bobjc_alloc(?:WithZone|_init)?\s*\(', body)))
    add('startup calls present as source messages or objc_msgSend selectors',
        source_level or generic,
        'source-level' if source_level else ('generic' if generic else 'missing'))
    if source_level:
        add('NSApplication type in main body', bool(re.search(r'\bNSApplication\b', body)))
        add('FixtureDelegate type in main body', bool(re.search(r'\bFixtureDelegate\b', body)))
    else:
        # Annotations name the classes next to the calls; require them in the
        # raw text (comment or code) only when the real calls are present.
        add('NSApplication type named', 'NSApplication' in text)
        add('FixtureDelegate type named', 'FixtureDelegate' in text)
    if generic and not source_level:
        add('no Objective-C runtime lowering left in main', False,
            'generic objc_msgSend fallback (expected only if source rendering is not used)')
    return checks


def delegate_checks(text, method):
    """Generic quality checks for a named Swift/AppKit method or its @objc thunk.

    These are the engine's general method-path properties, not sample answers:
    readable qualified function/call names, no raw concatenated Swift spellings
    or file-private discriminators, message/property syntax with no unknown
    receiver on known AppKit receivers, no `arguments inferred` annotation, no
    runtime lowering or `objc_msgSend$` helpers, no `extern` inside the body and
    no synthetic `g_<address>` globals for class references.
    """
    checks = []

    def add(name, ok, detail=''):
        checks.append((name, bool(ok), detail))

    code, lines, span, externs = shape(text, None)
    add('function definition present', span is not None)
    if span is None:
        return checks
    body = body_of(code, span)
    header_line = code[:span[1]].splitlines()[-1] if code[:span[1]] else ''
    add(f'{method} or its Objective-C method named in the function header',
        method in header_line or method.replace('_', ':') in header_line,
        repr(header_line.strip()[:160]))
    add('no receiver class unknown', 'receiver class unknown' not in text)
    add('no arguments inferred annotation', 'arguments inferred' not in text)
    add('no runtime lowering calls', not re.search(
        r'\bobjc_(?:msgSend\w*|opt_self|opt_class|allocWithZone|alloc_init|alloc'
        r'|retainAutoreleasedReturnValue|release|autoreleasePool\w*)\s*\(', code))
    add('no objc_msgSend$ helpers', 'objc_msgSend$' not in text and 'objc_msgSend_' not in code)
    add('no type_metadata_accessor_for_ names', 'type_metadata_accessor_for_' not in text)
    add('no direct_field_offset_for_ names', 'direct_field_offset_for_' not in text)
    add('no mangled ___C_ or file-private hash names',
        '___C_' not in text and not re.search(r'in__[0-9A-F]{16,}', text)
        and not re.search(r'_[0-9A-F]{24,}LL', text))
    add('no synthetic g_<address> globals', not re.search(r'\bg_[0-9a-fA-F]{4,}\b', text))
    add('no extern inside function body', not [line for _, line, inside in externs if inside])
    add('no raw concatenated Swift function names', not re.search(
        r'FixtureApp_[A-Z]\w*_[a-z]', code) and 'Foundation_' not in code and 'Swift_' not in code)
    residual = residual_outside(code, span)
    add('no code outside the function definition other than type declarations',
        not residual, repr(residual[:120]))
    return checks


def delegate_message_checks(text, method):
    """Message/property expectations for the named delegated methods.

    Each entry is a generic source-level form that a readable @objc method
    using the AppKit API would show: the selector in message syntax or a
    property expression. Returns (name, ok) pairs; the checks only apply when
    the function is printed as source-level Objective-C pseudocode, otherwise
    `delegate_checks` still require readable names and no unknown receivers.
    """
    if method not in DELEGATE_EXPECT:
        return []
    code = strip_comments(text)
    checks = []
    if method == 'applicationDidFinishLaunching':
        checks.append(('[NSApplication sharedApplication]', bool(re.search(
            r'\[\s*NSApplication\s+sharedApplication\s*\]', code))))
        checks.append(('setActivationPolicy: call',
                       bool(re.search(r'(?:\.setActivationPolicy|\[\s*[\w.]+\s+setActivationPolicy)\s*:?', code))))
        checks.append(('activateIgnoringOtherApps: call', bool(re.search(
            r'(?:\[\s*[\w.]+\s+activateIgnoringOtherApps|\[\s*[\w.]+\s+activate)\s*:?', code))))
    elif method == 'showPanel':
        checks.append(('setFrameOrigin: on window', bool(re.search(
            r'\[\s*\w+\s+setFrameOrigin|\w+\.frameOrigin\s*=', code))))
        checks.append(('alphaValue property or setAlphaValue:',
                       bool(re.search(r'\.alphaValue\s*=|setAlphaValue\s*:', code))))
        checks.append(('orderFrontRegardless call', 'orderFrontRegardless' in code))
    elif method == 'hidePanel':
        checks.append(('orderOut: call', 'orderOut' in code))
    elif method == 'makeView':
        checks.append(('addSubview: call or addSubview property',
                       bool(re.search(r'addSubview', code))))
        checks.append(('wantsLayer property or setWantsLayer:',
                       bool(re.search(r'\.wantsLayer\s*=|setWantsLayer\s*:', code))))
    return checks


DELEGATE_EXPECT = {
    'applicationDidFinishLaunching', 'showPanel', 'hidePanel', 'makeView',
}

# Swift-language pseudocode style targets for Swift-defined methods. These are
# a separate report section ("Swift-style targets"): they are listed and
# counted without changing the main gate exit status unless --strict-swift is
# given. The negative control (plainAdd) stays on the generic C-style path.
SWIFT_STYLE_METHODS = ('applicationDidFinishLaunching', 'showPanel', 'hidePanel', 'makeView', 'launchApp')

SWIFT_RUNTIME = re.compile(
    r'\bswift_(?:bridgeObjectRetain|bridgeObjectRelease|retain|retain_n|release|release_n'
    r'|beginAccess|endAccess|isUniquelyReferenced\w*|allocObject|unknownObjectWeakInit'
    r'|unknownObjectWeakAssign|initStaticObject|once)\s*\('
    r'|(?<![\w$])__trap\s*\(')
C_INT_TYPES = re.compile(r'\b(?:u?int(?:8|16|32|64|128)_t|size_t|ssize_t|ptrdiff_t)\b')
C_CASTS = re.compile(r'\*\(\s*(?:u?int(?:8|16|32|64|128)_t|struct\s+\w+|void)\s*\*+\s*\)'
                     r'|\(\s*(?:u?int(?:8|16|32|64|128)_t|struct\s+\w+)\s*\*+\s*\)')
FIELD_OFFSET_NAME = re.compile(r'\bdirect_field_offset_for_\w*')
RAW_STDLIB_NAME = re.compile(r'(?<![\w$])_[sS]s[A-Za-z0-9_$]+')
# Long object-name identifiers that hide Swift method calls (runtime calls are
# matched separately and never count here).
LONG_CALL_IDENT = re.compile(r'(?<![\w$])(?<!\bswift_)[A-Za-z_$][A-Za-z0-9_$]{27,}\s*\(')


def swift_style_checks(text, method):
    """Swift-language pseudocode checks for one Swift-defined method.

    The header must be a Swift `func` declaration carrying the method name
    and no C return type; locals use `let`/`var`; stored-property accesses
    through the field offset table appear as `self.<field>`; C spellings,
    synthetic `struct s_...` types, C casts, `__result_<reg>()`, Swift runtime
    lowering and `__trap`, `direct_field_offset_for_`, raw stdlib linkage
    names, `arguments inferred`, optional sentinels and C-struct pointer
    headers must be gone. `launchApp` has no stored-property access, so its
    `self.` expectation is "no field offset symbols" rather than a count.

    Every method gets the same 12 checks: one header check (Swift `func`
    signature named after the method, without a C return type), one
    `self.<property>` check (for `launchApp`: no field offset symbols or
    C struct-pointer parameters), and 10 absence checks.
    """
    checks = []

    def add(name, ok, detail=''):
        checks.append((name, bool(ok), detail))

    code, lines, span, externs = shape(text, None)
    styled = [line.strip() for line in code.splitlines() if line.strip()]
    header = ''
    for line in styled:
        if line.startswith(('struct ', 'typedef ', 'extern ')) or line == '}':
            continue
        header = line
        break
    blunt = re.match(r'^(?:u?int\w+_t|void|struct\s+\w+|char|long)\b', header)
    add(f'Swift `func` header names {method} without a C return type',
        header.startswith('func ') and method in header.split('(')[0]
        and re.match(r'^func\s+[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*\s*\(', header) is not None
        and blunt is None,
        repr(header[:160]))
    add('no C integer types in the body', not C_INT_TYPES.search(code),
        ', '.join(sorted(set(C_INT_TYPES.findall(code)))[:4]))
    add('no synthetic struct s_<address> types', not re.search(r'\bstruct\s+s_[0-9a-fA-F]+_\d+', code))
    add('no C pointer casts such as *(uint64_t*)', not C_CASTS.search(code),
        (C_CASTS.search(code).group(0) if C_CASTS.search(code) else ''))
    add('no __result_<reg>() helpers', '__result_' not in code)
    add('no Swift runtime lowering calls or __trap', not SWIFT_RUNTIME.search(code),
        ', '.join(sorted(set(m.group(0).strip() for m in SWIFT_RUNTIME.finditer(code)))[:4]))
    add('no direct_field_offset_for_ names', not FIELD_OFFSET_NAME.search(code),
        ', '.join(sorted(set(FIELD_OFFSET_NAME.findall(code)))[:2]))
    add('no raw stdlib linkage names (_sS/_ss)',
        not [n for n in RAW_STDLIB_NAME.findall(code) if not re.match(r'_[sS]\d', n)],
        ', '.join([n for n in RAW_STDLIB_NAME.findall(code) if not re.match(r'_[sS]\d', n)][:3]))
    add('no arguments inferred annotation', 'arguments inferred' not in text)
    add('no ^? _? N? optional sentinels', not re.search(r'\b[_\^N]\?', code),
        ', '.join(sorted(set(re.findall(r'\b[_\^N]\?', code)))[:3]))
    adds_self = method in ('showPanel', 'hidePanel', 'makeView', 'applicationDidFinishLaunching')
    selfs = sorted(set(re.findall(r'\bself\.([A-Za-z_]\w*)', code)))
    if adds_self:
        add('self.<stored property> access present', bool(selfs), repr(selfs))
    else:
        add('no field offset symbols in a method without stored properties',
            not FIELD_OFFSET_NAME.search(code), repr(selfs))
    if method == 'makeView':
        add('self.settings read', 'settings' in selfs, repr(selfs))
    elif method in ('showPanel', 'hidePanel'):
        add('self.panel and self.visible members used',
            {'panel', 'visible'}.issubset(set(selfs)), repr(selfs))
    elif method == 'applicationDidFinishLaunching':
        add('self.panel stored through a member', 'panel' in selfs, repr(selfs))
    else:
        add('no legacy C struct-pointer parameter in the header',
            not re.search(r'struct\s+\w+\s*\*\s*(?:rdi|x0)\b', header), repr(header[:120]))
    return checks


def swift_style_metrics(text):
    """Counts printed alongside the Swift-style target checks (informational)."""
    code = strip_comments(text)
    metrics = {
        'lines': len(code.splitlines()),
        'func_header': bool(next((line for line in code.splitlines()
                                  if line.strip() and not line.strip().startswith(('struct ', 'extern '))),
                                 '').strip().startswith('func ')),
        'let_var': len(re.findall(r'(?<![\w$])(?:let|var)\s+[A-Za-z_]\w*\s*(?::[^=;{]+)?=', code)),
        'c_types': len(C_INT_TYPES.findall(code)),
        'c_casts': len(C_CASTS.findall(code)),
        'swift_runtime': len(SWIFT_RUNTIME.findall(code)),
        'self_fields': len(set(re.findall(r'\bself\.([A-Za-z_]\w*)', code))),
        'field_offset': len(FIELD_OFFSET_NAME.findall(code)),
        'raw_stdlib': len([n for n in RAW_STDLIB_NAME.findall(code)
                           if not re.match(r'_s[sS]\d', n)]),
        'long_call_ids': len(LONG_CALL_IDENT.findall(code)),
        'long_ids': len(re.findall(r'(?<![\w$])[A-Za-z_$][A-Za-z0-9_$]{40,}', code)),
        'arguments_inferred': code.count('arguments inferred'),
    }
    return metrics


def report_swift_style(label, checks, metrics, pseudocode, show):
    """Report one Swift-style target; returns (unmet, total, satisfied)."""
    failed = [item for item in checks if not item[1]]
    status = 'swift-style' if not failed else 'swift-gap'
    print(f'[{status}] {label}: {len(checks) - len(failed)}/{len(checks)} Swift-style targets '
          f'(func_header={metrics["func_header"]}, let/var={metrics["let_var"]}, '
          f'c_types={metrics["c_types"]}, c_casts={metrics["c_casts"]}, '
          f'runtime={metrics["swift_runtime"]}, self_fields={metrics["self_fields"]}, '
          f'field_offset={metrics["field_offset"]}, raw_stdlib={metrics["raw_stdlib"]}, '
          f'long_ids={metrics["long_ids"]})')
    for item in failed:
        name = item[0]
        detail = item[2] if len(item) > 2 else ''
        extra = f' ({detail})' if detail else ''
        print(f'    - {name}{extra}')
    if show:
        print('    pseudocode:')
        for line in pseudocode.splitlines():
            print('      ' + line)
    return len(failed), len(checks), len(checks) - len(failed)


def plain_checks(text, function_name):
    code = strip_comments(text)
    checks = []

    def add(name, ok, detail=''):
        checks.append((name, bool(ok), detail))

    add('pseudocode present', bool(text.strip()))
    span = find_function(code, function_name)
    if span is None:
        # The decompiler's c_identifier may prefix/suffix the function name
        # (e.g. `FixtureApp_plainAdd_Swift_Int_...`); accept a definition whose
        # whole identifier contains the requested one.
        for match in re.finditer(r'(?<![\w$])([A-Za-z_$][\w$]*)\s*\(', code):
            if function_name in match.group(1):
                span = find_function(code, match.group(1))
                if span is not None:
                    break
    add(f'{function_name} function definition present', span is not None)
    body = body_of(code, span) if span is not None else ''
    # A Swift-defined control function keeps its Swift rendering (`return a + b`
    # has no semicolon); the C body also ends its return with `;`.
    add('arithmetic return retained in body',
        bool(re.search(r'\breturn\b[^;\n]*\+[^;\n]*;?\s*$', body, re.M)))
    add('no Objective-C lowering', 'objc_' not in code)
    add('no AppKit types or messages',
        'NSApplication' not in text and 'sharedApplication' not in text)
    add('no extern globals', not re.search(r'^\s*extern\b', code, re.M))
    add('no code outside the function definition',
        span is not None and not residual_outside(code, span))
    return checks


def decompile(engine, binary, store, target='main', image=None, budget_ms=60000):
    command = [str(engine), 'decompile', str(binary), target, '--store', str(store),
               '--budget-ms', str(budget_ms), '--detail', 'full']
    if image is not None:
        command += ['--image', str(image)]
    last = None
    for _ in range(4):
        result = subprocess.run(command, capture_output=True, text=True, timeout=240)
        if result.returncode != 0:
            return {'_error': (result.stderr or result.stdout).strip() or f'exit {result.returncode}',
                    '_command': command}
        try:
            last = json.loads(result.stdout)
        except json.JSONDecodeError:
            return {'_error': 'non-JSON response: ' + result.stdout[:400], '_command': command}
        if last.get('status') != 'preparing':
            return last
    last['_error'] = 'still preparing after repeated calls'
    return last


def symbol_address(binary, needle):
    for line in run('xcrun', 'nm', '-nU', binary).splitlines():
        parts = line.split()
        if len(parts) >= 3 and needle in parts[2]:
            return hex(int(parts[0], 16))
    raise RuntimeError(f'no symbol matching {needle!r} in {binary}')


def universal_arches(binary):
    return run('xcrun', 'lipo', '-archs', binary).split()


def delegate_symbols_of(binary):
    return [line.split()[2] for line in run('xcrun', 'nm', '-nU', binary).splitlines()
            if len(line.split()) >= 3 and line.split()[2].startswith('_$s10FixtureApp')]


def report(label, checks, pseudocode, show):
    failed = [item for item in checks if not item[1]]
    status = 'pass' if not failed else 'FAIL'
    print(f'[{status}] {label}: {len(checks) - len(failed)}/{len(checks)} checks')
    for item in failed:
        name, ok = item[0], item[1]
        detail = item[2] if len(item) > 2 else ''
        extra = f' ({detail})' if detail else ''
        print(f'    - {name}{extra}')
    if failed or show:
        print('    pseudocode:')
        for line in pseudocode.splitlines():
            print('      ' + line)
    return len(failed)


def report_quality(label, checks, pseudocode, show):
    """Report a general-method quality target without gating the exit status.

    Returns (failed_count, total). The checks are the same generic quality
    targets as for main, but general method-path improvements are still in
    progress: they are counted and listed here, and only affect the exit
    status with --strict-methods.
    """
    failed = [item for item in checks if not item[1]]
    status = 'target-met' if not failed else 'quality-gap'
    print(f'[{status}] {label}: {len(checks) - len(failed)}/{len(checks)} quality targets')
    for item in failed:
        name = item[0]
        detail = item[2] if len(item) > 2 else ''
        extra = f' ({detail})' if detail else ''
        print(f'    - {name}{extra}')
    if failed or show:
        print('    pseudocode:')
        for line in pseudocode.splitlines():
            print('      ' + line)
    return len(failed), len(checks)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--engine', type=Path, default=os.environ.get('ZWORD_ENGINE'),
                        help='zword CLI (defaults to $ZWORD_ENGINE)')
    parser.add_argument('--output', type=Path,
                        help='new directory for built fixtures and store (default: temporary)')
    parser.add_argument('--budget-ms', type=int, default=60000)
    parser.add_argument('--show', action='store_true', help='print all pseudocode')
    parser.add_argument('--strict-methods', action='store_true',
                        help='count general-method quality targets toward the exit status '
                             '(default: reported separately, main gate is the exit gate)')
    parser.add_argument('--strict-swift', action='store_true',
                        help='count Swift-style pseudocode targets (delegate.swift methods) '
                             'toward the exit status (default: reported separately)')
    args = parser.parse_args()
    if not __debug__:
        parser.error('assertions must be enabled')
    if args.engine is None:
        parser.error('--engine or ZWORD_ENGINE is required')
    engine = args.engine.resolve()
    if not engine.is_file():
        parser.error(f'engine not found: {engine}')

    # The CLI refuses stores below a writable non-sticky parent; $TMPDIR is
    # not always one. Prefer the system /private/tmp sticky directory.
    temp_parent = '/private/tmp' if os.path.isdir('/private/tmp') else None
    with tempfile.TemporaryDirectory(prefix='zword-objc-main-', dir=temp_parent) as tmp:
        if args.output is None:
            build = Path(tmp) / 'fixture'
        else:
            build = args.output.resolve()
            if build.exists():
                parser.error(f'output directory already exists: {build}')
        run(HERE / 'build.sh', build)
        store = build / 'store'
        store.mkdir(mode=0o700)

        arches = universal_arches(build / 'FixtureApp-universal')
        if sorted(arches) != ['arm64', 'x86_64']:
            raise RuntimeError(f'unexpected universal architectures: {arches}')

        failures = 0
        method_failures = 0
        method_checks = 0
        method_cases = 0
        swift_cases = 0
        objc_cases = 0
        style_failures = 0
        style_checks = 0
        style_cases = 0

        for arch in ('x86_64', 'arm64'):
            binary = build / f'FixtureApp-{arch}'
            result = decompile(engine, binary, store, budget_ms=args.budget_ms)
            text = result.get('pseudocode') or ''
            if result.get('_error'):
                checks = [('decompile succeeded', False, result['_error'])]
            else:
                checks = [('decompile complete', result.get('complete_text') is True,
                           repr(result.get('status')))]
                checks.append(('thin binary reports no slice selector',
                               result.get('image_selection') is None,
                               repr(result.get('image_selection'))))
                checks += swift_checks(text)
            failures += report(f'Swift thin {arch}', checks, text, args.show)
            swift_cases += 1

            address = symbol_address(binary, 'plainAdd')
            plain = decompile(engine, binary, store, target=address, budget_ms=args.budget_ms)
            plain_text = plain.get('pseudocode') or ''
            if plain.get('_error'):
                checks = [('decompile succeeded', False, plain['_error'])]
            else:
                checks = [('thin binary reports no slice selector',
                           plain.get('image_selection') is None,
                           repr(plain.get('image_selection')))]
                checks += plain_checks(plain_text, 'plainAdd')
            failures += report(f'Swift plain control {arch}', checks, plain_text, args.show)
            swift_cases += 1

        universal = build / 'FixtureApp-universal'
        for index, arch in enumerate(arches):
            result = decompile(engine, universal, store, image=index, budget_ms=args.budget_ms)
            text = result.get('pseudocode') or ''
            selection = result.get('image_selection') or {}
            checks = []
            if result.get('_error'):
                checks.append(('decompile succeeded', False, result['_error']))
            else:
                checks.append(('universal slice selection',
                               selection.get('architecture') == arch, repr(selection.get('architecture'))))
                checks.append(('decompile complete', result.get('complete_text') is True,
                               repr(result.get('status'))))
                checks += swift_checks(text)
            failures += report(f'Swift universal --image {index} ({arch})', checks, text, args.show)
            swift_cases += 1

        for arch in ('x86_64', 'arm64'):
            binary = build / f'FixtureDelegate-{arch}'
            delegate_symbols = delegate_symbols_of(binary)
            for method in sorted(DELEGATE_EXPECT):
                symbol = next((name for name in delegate_symbols if name.endswith('F') and method in name), None)
                if symbol is None:
                    checks = [('method symbol present', False, method)]
                    text = ''
                else:
                    result = decompile(engine, binary, store, target=symbol, budget_ms=args.budget_ms)
                    text = result.get('pseudocode') or ''
                    if result.get('_error'):
                        checks = [('decompile succeeded', False, result['_error'])]
                    else:
                        checks = [('decompile complete', result.get('complete_text') is True,
                                   repr(result.get('status')))] + delegate_checks(text, method)
                        checks += delegate_message_checks(text, method)
                    if not result.get('_error'):
                        style_checks_list = swift_style_checks(text, method)
                        metrics = swift_style_metrics(text)
                        unmet, total, met = report_swift_style(
                            f'Swift-style {method} {arch}', style_checks_list, metrics, text,
                            args.show)
                        style_failures += unmet
                        style_checks += total
                        style_cases += 1
                failed, total = report_quality(f'Swift delegate {method} {arch}', checks,
                                               text, args.show)
                method_failures += failed
                method_checks += total
                method_cases += 1
                if symbol is not None:
                    thunk = symbol + 'To'
                    if any(name == thunk for name in delegate_symbols):
                        result = decompile(engine, binary, store, target=thunk, budget_ms=args.budget_ms)
                        thunk_text = result.get('pseudocode') or ''
                        if result.get('_error'):
                            checks = [('decompile succeeded', False, result['_error'])]
                        else:
                            checks = delegate_checks(thunk_text, method)
                        failed, total = report_quality(f'Swift delegate thunk {method} {arch}',
                                                       checks, thunk_text, args.show)
                        method_failures += failed
                        method_checks += total
                        method_cases += 1
            launch = next((name for name in delegate_symbols
                           if 'launchApp' in name and name.endswith('F')), None)
            if launch is not None:
                result = decompile(engine, binary, store, target=launch, budget_ms=args.budget_ms)
                launch_text = result.get('pseudocode') or ''
                if not result.get('_error'):
                    style_checks_list = swift_style_checks(launch_text, 'launchApp')
                    metrics = swift_style_metrics(launch_text)
                    unmet, total, met = report_swift_style(
                        f'Swift-style launchApp {arch}', style_checks_list, metrics, launch_text,
                        args.show)
                    style_failures += unmet
                    style_checks += total
                    style_cases += 1

        for arch in ('x86_64', 'arm64'):
            binary = build / f'FixtureObjC-{arch}'
            result = decompile(engine, binary, store, budget_ms=args.budget_ms)
            text = result.get('pseudocode') or ''
            if result.get('_error'):
                checks = [('decompile succeeded', False, result['_error'])]
            else:
                checks = [('decompile complete', result.get('complete_text') is True,
                           repr(result.get('status')))]
                checks.append(('thin binary reports no slice selector',
                               result.get('image_selection') is None,
                               repr(result.get('image_selection'))))
                checks += objc_checks(text)
            failures += report(f'ObjC thin {arch}', checks, text, args.show)
            objc_cases += 1

            address = symbol_address(binary, 'fixture_plain_add')
            plain = decompile(engine, binary, store, target=address, budget_ms=args.budget_ms)
            plain_text = plain.get('pseudocode') or ''
            if plain.get('_error'):
                checks = [('decompile succeeded', False, plain['_error'])]
            else:
                checks = [('thin binary reports no slice selector',
                           plain.get('image_selection') is None,
                           repr(plain.get('image_selection')))]
                checks += plain_checks(plain_text, 'fixture_plain_add')
            failures += report(f'ObjC plain control {arch}', checks, plain_text, args.show)
            objc_cases += 1

        print(f'Main gate cases: {swift_cases + objc_cases} '
              f'(Swift {swift_cases} entry/negative cases, ObjC {objc_cases}); '
              f'main gate failed checks: {failures}')
        print(f'General-method quality targets (informational unless --strict-methods): '
              f'{method_cases} cases, {method_failures} open items out of {method_checks} checks')
        print(f'Swift-style targets (informational unless --strict-swift): '
              f'{style_cases} cases, {style_failures} open items out of {style_checks} checks')
        if args.strict_methods:
            print(f'Strict mode: exit status includes {method_failures} general-method open items')
            failures += method_failures
        if args.strict_swift:
            print(f'Strict mode: exit status includes {style_failures} Swift-style open items')
            failures += style_failures
        return 1 if failures else 0


if __name__ == '__main__':
    sys.exit(main())
