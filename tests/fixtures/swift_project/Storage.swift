import Foundation
import Synchronization

@available(macOS 15.0, *)
public final class Snapshot: NSObject {
    public let active = Mutex(false)
    public let titles = Mutex<[Int: String]>([:])
    public let selection = Mutex<Set<String>>([])
}

open class Limits {
    public var pad: String = ""
    public var maximum: Int = 20
    public init() {}
    open func apply(_ value: Int) -> Int {
        if value < 0 { return 0 }
        return min(value, maximum)
    }
    open func reset() { maximum = 0 }
}

@objc(SampleFormatter) public final class Formatter: NSObject {
    @objc public var prefix: String = ""
    @objc public func format(_ input: String) -> String { prefix + input }
}
