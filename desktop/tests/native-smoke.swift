// Run from the repository root after packaging. Uses only a fresh local
// Studio window. Never send global keystrokes or ask for system permissions.
import AppKit
import ApplicationServices
import Foundation
import Vision
import ScreenCaptureKit

// Use a desktop-independent filter, including when another window covers Studio.
@available(macOS 14.0, *)
func capture(_ id: UInt32, _ pid: pid_t) throws -> CGImage {
    var image: Result<CGImage, Error>?
    SCShareableContent.getExcludingDesktopWindows(true, onScreenWindowsOnly: true) { content, error in
        guard let window = content?.windows.first(where: { $0.windowID == id && $0.owningApplication?.processID == pid }) else {
            DispatchQueue.main.async { image = .failure(error ?? Failure("Studio window unavailable for capture")) }
            return
        }
        let options = SCStreamConfiguration()
        options.width = Int(window.frame.width * 2)
        options.height = Int(window.frame.height * 2)
        options.showsCursor = false
        SCScreenshotManager.captureImage(contentFilter: SCContentFilter(desktopIndependentWindow: window), configuration: options) { result, error in
            DispatchQueue.main.async {
                if let result { image = .success(result) }
                else { image = .failure(error ?? Failure("No Studio window image")) }
            }
        }
    }
    return try waitFor("window capture") { image }.get()
}

struct Failure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

func waitFor<T>(_ label: String, _ f: () throws -> T?) throws -> T {
    let end = Date().addingTimeInterval(20)
    repeat {
        if let result = try f() { return result }
        RunLoop.current.run(until: Date().addingTimeInterval(0.25))
    } while Date() < end
    throw Failure("Timed out waiting for \(label)")
}

func run() throws {
    guard #available(macOS 14.0, *) else { throw Failure("This window test needs macOS 14 or later") }
    guard let session = CGSessionCopyCurrentDictionary() as? [String:Any],
          session["CGSSessionScreenIsLocked"] as? Bool != true,
          CGDisplayIsAsleep(CGMainDisplayID()) == 0 else {
        throw Failure("Native window test unavailable while the display is asleep or locked")
    }
    guard AXIsProcessTrusted(), CGPreflightScreenCaptureAccess() else {
        throw Failure("This optional check requires existing Accessibility and Screen Recording access")
    }
    let root = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
    let url = root.appendingPathComponent("target/release/Zword Studio.app").resolvingSymlinksInPath()
    let studioID = "dev.zword.studio"
    guard Bundle(url: url)?.bundleIdentifier == studioID else { throw Failure("Build Studio first") }
    let existingPIDs = Set(NSRunningApplication.runningApplications(withBundleIdentifier: studioID).map(\.processIdentifier))
    let configuration = NSWorkspace.OpenConfiguration()
    configuration.createsNewApplicationInstance = true
    configuration.activates = false // Only focus the returned instance after verifying its PID.
    var launch: Result<NSRunningApplication, Error>?
    NSWorkspace.shared.openApplication(at: url, configuration: configuration) { app, error in
        if let app { launch = .success(app) }
        else { launch = .failure(error ?? Failure("Could not launch Studio")) }
    }
    let app = try waitFor("Studio launch") { launch }.get()
    let pid = app.processIdentifier
    guard pid > 0, !existingPIDs.contains(pid), !app.isTerminated,
          app.bundleIdentifier == studioID,
          app.bundleURL?.resolvingSymlinksInPath().path == url.path else {
        throw Failure("Expected a separate local Studio process")
    }
    defer { app.terminate() }
    let axApp = AXUIElementCreateApplication(pid)
    func axWindow() -> AXUIElement? {
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(axApp, kAXWindowsAttribute as CFString, &value) == .success,
              let windows = value as? [AXUIElement] else { return nil }
        return windows.first { window in
            var role: CFTypeRef?
            guard AXUIElementCopyAttributeValue(window, kAXRoleAttribute as CFString, &role) == .success else { return false }
            return (role as? String) == kAXWindowRole
        }
    }
    func focusTestWindow() throws {
        guard !app.isTerminated else { throw Failure("Test process exited") }
        _ = app.activate(options: [.activateAllWindows])
        let window = try waitFor("Studio accessibility window") { axWindow() }
        _ = AXUIElementSetAttributeValue(window, kAXMainAttribute as CFString, kCFBooleanTrue)
        _ = AXUIElementSetAttributeValue(window, kAXFocusedAttribute as CFString, kCFBooleanTrue)
        RunLoop.current.run(until: Date().addingTimeInterval(0.08))
    }
    func windows() -> [[String:Any]] {
        let list = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String:Any]] ?? []
        return list.filter { $0["kCGWindowOwnerPID"] as? Int32 == pid && $0["kCGWindowLayer"] as? Int == 0 }
    }
    let number: UInt32 = try waitFor("Studio window") {
        for w in windows() {
            if let bounds = w["kCGWindowBounds"] as? [String:Any],
               let width = bounds["Width"] as? Double, width >= 700,
               let height = bounds["Height"] as? Double, height >= 460 {
                return w["kCGWindowNumber"] as? UInt32
            }
        }
        return nil
    }
    try focusTestWindow()
    RunLoop.current.run(until: Date().addingTimeInterval(1))
    func press(_ key: CGKeyCode, _ flags: CGEventFlags = []) throws {
        guard !app.isTerminated, windows().contains(where: { $0["kCGWindowNumber"] as? UInt32 == number }) else {
            throw Failure("Test window disappeared")
        }
        try focusTestWindow()
        for down in [true,false] {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: down) else { throw Failure("No key event") }
            event.flags = flags
            event.postToPid(pid)
        }
    }
    // Inspect the test window only. Never log the OCR text or capture the file chooser.
    @discardableResult func expect(_ label: String, _ needles: [String]) throws -> CGImage {
        try waitFor(label) { () throws -> CGImage? in
            guard !app.isTerminated else { throw Failure("Test process exited") }
            let frame = try capture(number, pid)
            let read = VNRecognizeTextRequest()
            read.recognitionLanguages = ["zh-Hans", "en-US"]
            try VNImageRequestHandler(cgImage: frame).perform([read])
            let text = (read.results ?? []).compactMap { $0.topCandidates(1).first?.string }.joined().replacingOccurrences(of: " ", with: "")
            if needles.contains("开始分析") && text.contains("快速跳转") { return nil }
            return needles.allSatisfy { text.contains($0) } ? frame : nil
        }
    }
    try expect("welcome", ["开始分析", "打开文件"])
    print("Native Studio welcome window ready")
    try press(44, .maskCommand) // Cmd-/
    let frame = try expect("shortcut dialog", ["快速跳转", "并排查看指令"])
    if let path = ProcessInfo.processInfo.environment["ZWORD_SMOKE_SCREENSHOT"],
       let data = NSBitmapImageRep(cgImage: frame).representation(using: .png, properties: [:]) {
        try data.write(to: URL(fileURLWithPath: path), options: .withoutOverwriting)
    }
    try press(53) // Escape
    try expect("welcome after Escape", ["开始分析", "打开文件"])
    print("Native shortcuts displayed and dismissed")
    if CommandLine.arguments.contains("--resize") {
        guard let window = axWindow() else { throw Failure("Missing Studio test window") }
        func windowSize() -> CGSize? {
            var value: CFTypeRef?
            var size = CGSize.zero
            guard AXUIElementCopyAttributeValue(window, kAXSizeAttribute as CFString, &value) == .success,
                  let raw = value, CFGetTypeID(raw) == AXValueGetTypeID(),
                  AXValueGetValue(raw as! AXValue, .cgSize, &size) else { return nil }
            return size
        }
        func resize(_ target: CGSize) throws {
            var size = target
            guard let value = AXValueCreate(.cgSize, &size),
                  AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, value) == .success else {
                throw Failure("Resizing the test window failed")
            }
            _ = try waitFor("window resize") { windowSize() == target ? true : nil }
            try expect("welcome after resize", ["开始分析", "打开文件"])
        }
        guard let original = windowSize() else { throw Failure("Could not measure Studio window") }
        let compact = CGSize(width: 960, height: 660)
        try resize(original == compact ? CGSize(width: 1000, height: 700) : compact)
        try resize(original)
        print("Native welcome resized and restored")
    }
    if CommandLine.arguments.contains("--picker") {
        // NSOpenPanel can be a sheet, with no separate titled CGWindow.
        // Inspect only the test process's top-level dialogs and their buttons.
        func attribute(_ item: AXUIElement, _ key: String) -> CFTypeRef? {
            var value: CFTypeRef?
            guard AXUIElementCopyAttributeValue(item, key as CFString, &value) == .success else { return nil }
            return value
        }
        func panels() -> [AXUIElement] {
            let top = attribute(axApp, kAXWindowsAttribute) as? [AXUIElement] ?? []
            return top.filter { window in
                let subrole = attribute(window, kAXSubroleAttribute) as? String
                return subrole == kAXDialogSubrole || subrole == kAXSystemDialogSubrole ||
                    attribute(window, kAXModalAttribute) as? Bool == true
            } + top.flatMap { window in
                (attribute(window, kAXChildrenAttribute) as? [AXUIElement] ?? []).filter {
                    attribute($0, kAXRoleAttribute) as? String == kAXSheetRole
                }
            }
        }
        guard panels().isEmpty else { throw Failure("Unexpected dialog before Cmd-O") }
        try press(31, .maskCommand) // Cmd-O
        // Remote open panels can expose the buttons only under an AXGroup.
        // Never walk the browser, file table, sidebar or text fields.
        func chooserCancel(_ panel: AXUIElement) -> AXUIElement? {
            var queue = [panel]
            var cancel: AXUIElement?
            var open = false
            var seen = 0
            while let group = queue.popLast(), seen < 32 {
                seen += 1
                let children = attribute(group, kAXChildrenAttribute) as? [AXUIElement] ?? []
                for child in children.prefix(48) {
                    switch attribute(child, kAXRoleAttribute) as? String {
                    case kAXGroupRole, kAXSplitGroupRole: queue.append(child)
                    case kAXButtonRole:
                        switch attribute(child, kAXTitleAttribute) as? String {
                        case "Open", "打开": open = true
                        case "Cancel", "取消": cancel = child
                        default: break
                        }
                    default: break
                    }
                }
            }
            return open ? cancel : nil
        }
        let cancel: AXUIElement = try waitFor("file chooser") {
            let dialogs = panels()
            guard dialogs.count == 1 else { return nil }
            return chooserCancel(dialogs[0])
        }
        guard AXUIElementPerformAction(cancel, kAXPressAction as CFString) == .success else {
            throw Failure("Could not cancel the file chooser")
        }
        _ = try waitFor("closed chooser") { panels().isEmpty && axWindow() != nil ? true : nil }
        try expect("welcome after cancellation", ["开始分析", "打开文件"])
        print("Native chooser displayed and cancelled")
    }
}

do { try run() } catch { print(error); exit(1) }
