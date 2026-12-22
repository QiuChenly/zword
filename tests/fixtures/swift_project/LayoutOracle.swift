// A source-level, native-host reference. This auxiliary program knows the model
// types. No metadata from it is ever passed to the binary under test.
@main enum LayoutOracle {
    static func report<T>(_ t: T.Type, _ keys: [PartialKeyPath<T>] = []) {
        let offsets = keys.map { MemoryLayout<T>.offset(of: $0)! }
        let values = [MemoryLayout<T>.size, MemoryLayout<T>.stride, MemoryLayout<T>.alignment] + offsets
        print(String(reflecting: t), values.map(String.init).joined(separator: ","))
    }
    static func main() {
        report(Catalog.self, [\.revision, \.entries, \.index])
        report(Catalog.Row.self, [\.id, \.title, \.tags, \.metrics, \.note])
        report(Draft.self, [\.points, \.isModified])
        report(Draft.Row.self, [\.position, \.selected])
        report(Canvas.self, [\.opacity, \.scale, \.extent, \.grid, \.accents, \.focus, \.center])
        report(Dashboard.self, [\.board, \.canvas, \.source, \.draft, \.state, \.tree, \.selected, \.display, \.sortKey])
        report(Phase.self)
        report(Problem.self)
        report(Catalog.SortKey.self)
    }
}
