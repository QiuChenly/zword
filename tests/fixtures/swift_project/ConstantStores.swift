// Independent of Storage.swift and the existing method inventory.
open class Meter {
    public var count: Int = 0
    public var balance: Int64 = 0
    public var flags: UInt = 0
    public var ticket: UInt64 = 0

    public init() {}

    open func prime() { count = 42 }
    open func adjust() { count = -37 }
    open func markMissing() { count = -1 }
    open func enableAll() { flags = UInt.max }
    open func clearLowBit() { flags = UInt.max - 1 }
    open func lowerBound() { count = Int.min }
    open func exactInteger() { flags = 9_007_199_254_740_993 }
    open func debit() { balance = -37 }
    open func lastTicket() { ticket = UInt64.max }
    open func firstBalance() { balance = Int64.min }
    open func nextTicket() { ticket = 9_007_199_254_740_993 }

    open func resetPair() {
        count = 42
        balance = -37
    }

    open func resetAndReport() -> Int {
        count = 42
        return 7
    }

    open func resetAndNotify(_ notify: () -> Void) {
        count = 42
        notify()
    }
}

// Retain the vtable through dead stripping with only a C entry point exported.
@_cdecl("make_meter")
public func makeMeter() -> UnsafeMutableRawPointer {
    Unmanaged.passRetained(Meter()).toOpaque()
}
