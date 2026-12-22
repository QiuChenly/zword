// The same value types are used by the pure Swift and mixed executables.
public protocol Displayable { var title: String { get } }
public protocol RecordStore {
    associatedtype Record
    func lookup(_ id: Int) -> Record?
}

public struct Catalog {
    public struct Row: Displayable {
        public let id: Int
        public var title: String
        public var tags: [String]
        public var metrics: [String: Double?]
        public var note: String?
    }
    public let revision: UInt32
    public var entries: [Row]
    public var index: [Int: Row]
}

public struct Draft {
    public struct Row {
        public let position: (x: Int, y: Int)
        public var selected: Bool
    }
    public var points: [Row]
    public var isModified: Bool
}

public enum Problem: Error {
    case missing
    case rejected(code: Int, reason: String)
}

public enum Phase {
    case loading
    case ready(Catalog)
    case failed(Problem)
    case idle
}

public indirect enum Tree<A> {
    case item(A)
    case pair(Tree<A>, Tree<A>)
    case empty
}

public struct Bucket<A: Hashable, B> {
    public let key: A
    public var values: [B]
    public var grouped: [A: [B?]]
    public var transform: ((B) -> Bool)?
}

public struct Canvas {
    public var opacity: Float
    public var scale: Double
    public var extent: ClosedRange<Int>
    public var grid: [[Int]]
    public var accents: Set<String>
    public var focus: Draft.Row?
    public var center: (Double, Double)
}
