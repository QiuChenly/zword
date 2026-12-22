open class Board: Displayable {
    public var title: String
    public var budget: Int
    public let step: Double
    public weak var delegate: Board?
    public var onChange: (@MainActor @Sendable () -> Void)?
    public init(_ title: String, budget: Int, step: Double) {
        self.title = title
        self.budget = budget
        self.step = step
    }
    open func value(_ input: Int) -> Int {
        if input < 0 { return 0 }
        return min(input, budget)
    }
    open func describe(_ row: Catalog.Row) -> String { title + row.title }
}

public final class Timeline: Board, RecordStore {
    public var cache: [Int: Catalog.Row] = [:]
    public var history: [Phase] = []
    public var last: Result<String, Problem>?
    public override func value(_ input: Int) -> Int {
        return super.value(input) + cache.count
    }
    public func lookup(_ id: Int) -> Catalog.Row? { cache[id] }
}

extension Catalog {
    public enum SortKey: String { case title, date, weight }
    public func sorted(_ key: SortKey) -> [Row] {
        switch key {
        case .title: return entries.sorted { $0.title < $1.title }
        case .date: return entries.sorted { $0.id < $1.id }
        case .weight: return entries.sorted { $0.tags.count > $1.tags.count }
        }
    }
}

public struct Dashboard {
    public let board: Board
    public var canvas: Canvas
    public var source: Catalog
    public var draft: Draft
    public var state: Phase
    public var tree: Tree<Catalog.Row>
    public var selected: Bucket<String, Catalog.Row>
    public var display: (any Displayable)?
    public var sortKey: Catalog.SortKey
    public func render() -> [String] { source.sorted(sortKey).map(board.describe) }
}
