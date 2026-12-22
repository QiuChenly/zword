#!/usr/bin/env python3
"""Compile a stripped mixed fixture and compare every ivar to a source oracle."""
import argparse
import json
from pathlib import Path
import subprocess


# Swift source types and fully expanded reflection spellings. Change the
# surrounding storage independently of these expectations. No names or types
# are read back from Zword to construct the reference set.
TYPES = [
    ('Int', 'Swift.Int'), ('Int32', 'Swift.Int32'), ('UInt64', 'Swift.UInt64'),
    ('String', 'Swift.String'), ('Bool', 'Swift.Bool'), ('Double', 'Swift.Double'),
    ('Float', 'Swift.Float'), ('AnyObject', 'Swift.AnyObject'),
    ('any Error', 'Swift.Error'), ('any NSCopying', '__C.NSCopying'),
    ('any Sink', 'FieldBook.Sink'), ('any Reporter', 'FieldBook.Reporter'),
    ('any Listener', 'FieldBook.Listener'), ('Item', 'FieldBook.Item'),
    ('(Int, String)', '(Swift.Int, Swift.String)'),
    ('(any Sink & Reporter)', 'FieldBook.Reporter & FieldBook.Sink'),
    ('(NSObject & Sink)', '__C.NSObject & FieldBook.Sink'),
    ('AsyncStream<Item>.Continuation', 'Swift.AsyncStream<FieldBook.Item>.Continuation'),
    ('Box<Int>.Entry<String>', 'FieldBook.Box<Swift.Int>.Entry<Swift.String>'),
    ('(any Source<Item>)', 'any FieldBook.Source<Self.FieldBook.Source.Element == FieldBook.Item>'),
    ('((any Sink) -> Void)', '(FieldBook.Sink) -> ()'),
    ('(@Sendable (isolated Worker) async throws -> Void)',
     '@Sendable (isolated FieldBook.Worker) async throws -> ()'),
    ('(@MainActor @Sendable () -> Void)', '@Swift.MainActor @Sendable () -> ()'),
]
WRAPS = [
    ('({})?', 'Swift.Optional<{}>'),
    ('[{}]', 'Swift.Array<{}>'),
    ('[String: {}]', 'Swift.Dictionary<Swift.String, {}>'),
    ('[({})?]', 'Swift.Array<Swift.Optional<{}>>'),
    ('[Int: [{}]]', 'Swift.Dictionary<Swift.Int, Swift.Array<{}>>'),
]
PREAMBLE = '''import Foundation
@objc public protocol Sink: AnyObject { func accept() }
@objc public protocol Reporter: AnyObject { func report() }
public protocol Listener: AnyObject { func listen() }
public protocol Source<Element> { associatedtype Element }
public struct Item { public var title: String }
public struct Box<A> { public struct Entry<B> { public let x: A; public var y: B } }
public actor Worker {}
@objc(FBBoard) public final class Board: NSObject {
    public weak var delegate: (any Sink)?
'''
OBJC = '''#import <Foundation/Foundation.h>
struct Stream { void (*dispatch)(int); int state; };
@interface FBPacket : NSObject {
    @public struct Stream *stream;
    unsigned int count;
    NSString *title;
    double factor;
    id<NSCopying> copyable;
}
@end
@implementation FBPacket
@end
'''


def generate(folder):
    fields = {'delegate': 'weak Swift.Optional<FieldBook.Sink>'}
    lines = [PREAMBLE]
    for i, (src, expected) in enumerate(TYPES):
        for j, (syntax, spelling) in enumerate(WRAPS):
            key = f'f{i}_{j}'
            value = 'nil' if j == 0 else '[]' if syntax.startswith('[{') or syntax.startswith('[(') else '[:]'
            lines.append(f'    public var {key}: {syntax.format(src)} = {value}\n')
            fields[key] = spelling.format(expected)
    lines.append('}\n')
    (folder / 'Board.swift').write_text(''.join(lines))
    (folder / 'Packet.m').write_text(OBJC)
    return {'FBBoard': fields, 'FBPacket': {'stream': 'struct Stream *', 'count': 'unsigned int',
            'title': 'NSString *', 'factor': 'double', 'copyable': 'id<NSCopying>'}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('zword', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--arch', required=True, choices=['x86_64', 'arm64'])
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir()
    expected = generate(out)
    target = args.arch + '-apple-macos13.0'
    image = out / 'FieldBook.dylib'
    project = out / 'Recovered'
    subprocess.run(['xcrun', 'clang', '-O2', '-target', target, '-fobjc-arc', '-c', out / 'Packet.m',
                    '-o', out / 'Packet.o'], check=True)
    subprocess.run(['xcrun', 'swiftc', '-target', target, '-emit-library', '-O', '-whole-module-optimization',
                    '-gnone', '-Xlinker', '-dead_strip', '-module-name', 'FieldBook', out / 'Board.swift',
                    out / 'Packet.o', '-o', image], check=True)
    subprocess.run(['xcrun', 'strip', '-x', '-S', image], check=True)
    subprocess.run(['xcrun', 'codesign', '--force', '--sign', '-', image], check=True)
    subprocess.run([args.zword.resolve(), 'swift-project', image, '--store', out / 'store',
                    '--method-limit', '0', '--output', project], check=True, stdout=subprocess.DEVNULL)
    index = json.loads((project / 'index.json').read_text())
    seen = {}
    for c in index['declarations']:
        if c['kind'] != 'objc_class' or c['name'] not in expected:
            continue
        for v in c['ivars']:
            key = c['name'], v['name']
            if key in seen:
                raise ValueError('duplicate field')
            seen[key] = v.get('swift_type') or v.get('decoded_type')
    truth = {(k, n): ty for k, names in expected.items() for n, ty in names.items()}
    errors = [(k, truth.get(k), seen.get(k)) for k in sorted(truth.keys() | seen.keys())
              if k not in truth or truth[k] != seen.get(k)]
    total = len(truth.keys() | seen.keys())
    print(args.arch, 'source field matches', total - len(errors), '/', total)
    for item in errors[:12]:
        print(item)
    if errors:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
