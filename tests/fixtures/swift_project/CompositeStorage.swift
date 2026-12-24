import Foundation
import Synchronization

public protocol Marker: AnyObject {}

// A separate image keeps the size and method counts of Storage unchanged.
@available(macOS 15.0, *)
public final class CompositeStorage: NSObject {
    public let empty = Mutex(())
    public let pair = Mutex((left: 0, right: 1))
    public let target = Mutex<(NSObject & Marker)?>(nil)
    public let collection = Mutex<[(Int, String)]>([])
}
