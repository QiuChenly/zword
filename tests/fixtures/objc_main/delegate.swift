// Self-built Swift AppKit method fixture. Static analysis only; never run.
//
// Besides the top-level startup in main.swift, this file provides a named
// delegate with ordinary AppKit/Foundation work that a real application
// delegate typically contains: an @objc delegate callback, an action method,
// message sends to NSApp/NSApplication receivers, property access through
// AppKit getters and setters, alloc/init of an AppKit object and a Swift
// class instance stored in a property. The engine's generic method path
// should print readable names, message calls and receivers for these
// without any sample-specific rule.
import AppKit

final class AppDelegate: NSObject, NSApplicationDelegate {
    var settings = PanelSettings()
    var panel: NSWindow?
    var visible: Bool = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        _ = notification
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        app.activate(ignoringOtherApps: true)
        let window = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 320, height: 240),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false)
        window.title = "Fixture Panel"
        window.center()
        panel = window
        window.makeKeyAndOrderFront(nil)
    }

    @objc func showPanel() {
        guard let window = panel else { return }
        window.setFrameOrigin(NSPoint(x: settings.originX, y: settings.originY))
        window.alphaValue = settings.opacity
        window.orderFrontRegardless()
        visible = true
    }

    @objc func hidePanel() {
        panel?.orderOut(nil)
        visible = false
    }

    func makeView() -> NSView {
        let view = NSView(frame: NSRect(x: 0, y: 0, width: 200, height: 120))
        let label = NSTextField(labelWithString: settings.title)
        label.frame = NSRect(x: 8, y: 8, width: 180, height: 24)
        view.addSubview(label)
        view.wantsLayer = true
        return view
    }
}

final class PanelSettings {
    var title = "Settings"
    var originX: CGFloat = 200
    var originY: CGFloat = 160
    var opacity: CGFloat = 0.9
}

// Negative control: an ordinary function must stay on the generic path.
@inline(never)
func plainAdd(_ a: Int, _ b: Int) -> Int {
    return a &+ b
}

@inline(never)
func launchApp() {
    let app = NSApplication.shared
    let delegate = AppDelegate()
    app.delegate = delegate
    app.run()
}

launchApp()
