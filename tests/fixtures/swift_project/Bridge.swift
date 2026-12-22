import Foundation

// The runtime entry can forward to a separate Swift implementation.
public final class PlainShelf: NSObject {
    @inline(never) public override init() { super.init() }
}

// A call to super.init alone does not describe this initializer.
public final class NumberedShelf: NSObject {
    @objc public var number: Int
    @inline(never) public override init() {
        number = 41
        super.init()
    }
}
