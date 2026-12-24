// Self-built AppKit startup fixture. Static analysis only; never run.
//
// Top-level code compiles to the same compiler-generated main pattern as an
// AppKit app whose entry globals are Swift variables: objc_opt_self on the
// NSApplication class reference, sharedApplication, retain, a store into the
// Swift global `app`; the FixtureDelegate metadata accessor, allocWithZone,
// init, a store into the Swift global `delegate`; then setDelegate: and run.
import AppKit

final class FixtureDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {}
}

// Negative control: an ordinary function must stay on the generic path.
@inline(never)
func plainAdd(_ a: Int, _ b: Int) -> Int {
    return a &+ b
}

let app = NSApplication.shared
let delegate = FixtureDelegate()
app.delegate = delegate
app.run()
