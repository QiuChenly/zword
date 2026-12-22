#!/usr/bin/env python3
"""Diff two local Swift/Objective-C project indexes for the same image and scope.

Compare method-by-method so a new expression cannot mask a lost one. This
measures expression coverage only. Do not compare different input builds.
"""
import argparse
import json
from collections import Counter
from pathlib import Path


def identity(row):
    return row['owner'], row['method'], row['target']


def snapshot(folder):
    data = json.loads((folder / 'index.json').read_text())
    scope = Counter()
    declarations = Counter()
    for decl in data['declarations']:
        declarations[(decl['descriptor'], decl['kind'], decl['name'])] += 1
        entries = decl.get('methods', [])
        groups = entries.items() if isinstance(entries, dict) else [('vtable', entries)]
        for group, methods in groups:
            for index, method in enumerate(methods):
                scope[(decl['descriptor'], decl['kind'], group, index,
                       method.get('selector', method.get('synthetic_name')),
                       method.get('imp', method.get('target')))] += 1
    bodies = {}
    for row in data['implementations']:
        key = identity(row)
        if key in bodies:
            raise ValueError(f'ambiguous method identity {key!r}')
        if row.get('source_path'):
            view = row.get('source_view') or row.get('method_view') or {}
            # Older Objective-C views only had text. Compare the complete
            # rendered listing across both schema generations.
            expression = view.get('text') or view.get('expression')
            if not isinstance(expression, str) or not expression.strip():
                raise ValueError(f'empty view for {key!r}')
            path = (folder / row['source_path']).resolve()
            if (not path.is_relative_to(folder.resolve()) or not path.is_file()
                    or path.stat().st_size > 1024 * 1024 or expression not in path.read_text()):
                raise ValueError(f'missing or inconsistent source listing for {key!r}')
            bodies[key] = (view.get('basis', view.get('kind')), expression)
        else:
            bodies[key] = None
    if not (len(bodies) == data['method_bodies'] <= data['methods_attempted'] <= sum(scope.values())):
        raise ValueError('inconsistent implementation counts')
    return (data['binary_id'], data['architecture'], scope, declarations, data['methods_attempted']), bodies


def compare(before, after):
    context, a = snapshot(before)
    other, b = snapshot(after)
    if context != other or a.keys() != b.keys():
        raise ValueError('image, architecture, declaration scope or recovered method set changed')
    changes = []
    for key in sorted(a):
        if a[key] == b[key]:
            continue
        status = 'gained' if a[key] is None else 'lost' if b[key] is None else 'changed'
        changes.append(dict(owner=key[0], method=key[1], target=key[2], status=status,
                            before=a[key], after=b[key]))
    return dict(architecture=context[1], method_rows=sum(context[2].values()),
                compared_fragments=len(a), expressions_before=sum(map(bool, a.values())),
                expressions_after=sum(map(bool, b.values())), changes=changes)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    args = parser.parse_args()
    try:
        result = compare(args.before, args.after)
    except (ValueError, OSError, TypeError, KeyError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2, ensure_ascii=False))
    return int(any(change['status'] == 'lost' for change in result['changes']))


if __name__ == '__main__':
    raise SystemExit(main())
