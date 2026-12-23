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

// No user-supplied paths. Only combine the two existing TrailBook Mixed builds.
func makeFixture(root: URL, directory: URL) throws -> URL {
    func lipo(_ arguments: [String]) throws -> [String] {
        let process = Process(), output = Pipe()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/xcrun")
        process.arguments = ["lipo"] + arguments
        process.standardOutput = output
        try process.run()
        let data = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { throw Failure("lipo failed for TrailBook Mixed") }
        return String(decoding: data, as: UTF8.self).split(whereSeparator: \.isWhitespace).map(String.init)
    }
    let archs = ["x86_64", "arm64"]
    let inputs = try archs.map { arch in
        let url = root.appendingPathComponent("target/swift-projects/\(arch)/Inputs/Mixed")
        guard url.resolvingSymlinksInPath().path == url.path,
              try url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile == true,
              try lipo(["-archs", url.path]) == [arch] else { throw Failure("Expected a local thin \(arch) Mixed fixture") }
        let data = try Data(contentsOf: url, options: .mappedIfSafe)
        guard ["TrailBook", "Presenter", "Timeline"].allSatisfy({ data.range(of: Data($0.utf8)) != nil }) else {
            throw Failure("Missing TrailBook Mixed markers in \(arch) fixture")
        }
        return url.path
    }
    let url = directory.appendingPathComponent("TrailBookMixed-\(UUID().uuidString.prefix(8))")
    _ = try lipo(["-create"] + inputs + ["-output", url.path])
    guard try lipo(["-archs", url.path]).sorted() == archs.sorted() else { throw Failure("Unexpected Universal slices") }
    return url
}

func checkSession() throws {
    guard let session = CGSessionCopyCurrentDictionary() as? [String:Any],
          session["CGSSessionScreenIsLocked"] as? Bool != true,
          CGDisplayIsAsleep(CGMainDisplayID()) == 0 else {
        throw Failure("Native window test unavailable while the display is asleep or locked")
    }
    guard AXIsProcessTrusted(), CGPreflightScreenCaptureAccess() else {
        throw Failure("This optional check requires existing Accessibility and Screen Recording access")
    }
}

func run() throws {
    guard #available(macOS 14.0, *) else { throw Failure("This window test needs macOS 14 or later") }
    let options = CommandLine.arguments.dropFirst()
    guard options.allSatisfy({ ["--resize", "--picker", "--fixture"].contains($0) }) else {
        throw Failure("Usage: native-smoke.swift [--resize] [--picker] [--fixture]")
    }
    try checkSession()
    let fm = FileManager.default
    let root = URL(fileURLWithPath: fm.currentDirectoryPath).resolvingSymlinksInPath()
    let url = root.appendingPathComponent("target/release/Zword Studio.app").resolvingSymlinksInPath()
    let studioID = "dev.zword.studio"
    guard Bundle(url: url)?.bundleIdentifier == studioID else { throw Failure("Build Studio first") }
    let configuration = NSWorkspace.OpenConfiguration()
    var fixture: URL?, home: URL?
    if options.contains("--fixture") {
        // Studio remembers picker grants even when we cancel before preparing a slice.
        var template = Array(fm.temporaryDirectory.appendingPathComponent("StudioSmoke.XXXXXX").path.utf8CString)
        guard mkdtemp(&template) != nil else { throw Failure("Could not create private test directory") }
        let temporary = URL(fileURLWithPath: String(cString: template)).resolvingSymlinksInPath()
        let isolatedHome = temporary.appendingPathComponent("home")
        let inputs = temporary.appendingPathComponent("input")
        try fm.createDirectory(at: isolatedHome, withIntermediateDirectories: false)
        try fm.createDirectory(at: inputs, withIntermediateDirectories: false)
        home = isolatedHome
        configuration.environment = ["HOME": isolatedHome.path, "CFFIXED_USER_HOME": isolatedHome.path]
        fixture = try makeFixture(root: root, directory: inputs)
        print("Verified Universal TrailBook Mixed (x86_64, arm64)")
    }
    defer { if let fixture { try? fm.removeItem(at: fixture) } }
    let existingPIDs = Set(NSRunningApplication.runningApplications(withBundleIdentifier: studioID).map(\.processIdentifier))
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
    defer {
        if !app.isTerminated { app.terminate() }
        let end = Date().addingTimeInterval(3)
        while !app.isTerminated && Date() < end { RunLoop.current.run(until: Date().addingTimeInterval(0.1)) }
        if !app.isTerminated { print("Studio test process did not exit") }
    }
    let axApp = AXUIElementCreateApplication(pid)
    func attribute(_ item: AXUIElement, _ key: String) -> CFTypeRef? {
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(item, key as CFString, &value) == .success else { return nil }
        return value
    }
    func element(_ item: AXUIElement, _ key: String) -> AXUIElement? {
        guard let raw = attribute(item, key), CFGetTypeID(raw) == AXUIElementGetTypeID() else { return nil }
        return (raw as! AXUIElement)
    }
    func owned(_ item: AXUIElement) -> Bool {
        var owner: pid_t = 0
        return AXUIElementGetPid(item, &owner) == .success && owner == pid
    }
    func role(_ item: AXUIElement) -> String? { attribute(item, kAXRoleAttribute) as? String }
    func axWindow() -> AXUIElement? {
        guard let top = attribute(axApp, kAXWindowsAttribute) as? [AXUIElement], top.count == 1,
              owned(top[0]), role(top[0]) == kAXWindowRole,
              attribute(top[0], kAXSubroleAttribute) as? String == kAXStandardWindowSubrole,
              let children = attribute(top[0], kAXChildrenAttribute) as? [AXUIElement],
              !children.contains(where: { role($0) == kAXSheetRole }) else { return nil }
        return top[0]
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
    guard let main = axWindow() else { throw Failure("Expected one Studio test window without sheets") }
    if let home {
        var directory: ObjCBool = false
        let work = home.appendingPathComponent("Library/Caches/\(studioID)/engine")
        guard fm.fileExists(atPath: work.path, isDirectory: &directory), directory.boolValue,
              work.resolvingSymlinksInPath().path == work.path else { throw Failure("Studio test home not isolated") }
    }
    func checkWindow() throws {
        try checkSession()
        guard !app.isTerminated, windows().contains(where: { $0["kCGWindowNumber"] as? UInt32 == number }) else {
            throw Failure("Test window disappeared")
        }
    }
    func sendKey(_ key: CGKeyCode, _ flags: CGEventFlags = []) throws {
        try checkWindow()
        for down in [true,false] {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: down) else { throw Failure("No key event") }
            event.flags = flags
            event.postToPid(pid)
        }
    }
    func press(_ key: CGKeyCode, _ flags: CGEventFlags = []) throws {
        try checkWindow()
        guard axWindow() == main else { throw Failure("Unexpected Studio dialog") }
        try focusTestWindow()
        guard axWindow() == main else { throw Failure("Test window changed") }
        try sendKey(key, flags)
    }
    // Inspect the test window only. Never log the OCR text or capture the file chooser.
    @discardableResult func expect(_ label: String, _ needles: [String]) throws -> CGImage {
        try waitFor(label) { () throws -> CGImage? in
            try checkWindow()
            guard axWindow() == main else { return nil }
            let frame = try capture(number, pid)
            let read = VNRecognizeTextRequest()
            read.recognitionLanguages = ["zh-Hans", "en-US"]
            try VNImageRequestHandler(cgImage: frame).perform([read])
            let text = (read.results ?? []).compactMap { $0.topCandidates(1).first?.string }.joined().replacingOccurrences(of: " ", with: "")
            if needles.contains("打开文件") && ["快速跳转", "选择目标架构", "正在建立索引", "取消"].contains(where: { text.contains($0) }) { return nil }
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
    func picker(_ input: URL?) throws {
        // NSOpenPanel may be a separate dialog or a sheet on the Studio window.
        func panel() -> AXUIElement? {
            guard let top = attribute(axApp, kAXWindowsAttribute) as? [AXUIElement],
                  top.contains(main), top.count <= 2 else { return nil }
            let others = top.filter { $0 != main }
            if let dialog = others.first, owned(dialog) {
                let subrole = attribute(dialog, kAXSubroleAttribute) as? String
                if subrole == kAXDialogSubrole || subrole == kAXSystemDialogSubrole ||
                    attribute(dialog, kAXModalAttribute) as? Bool == true { return dialog }
            }
            guard others.isEmpty, let children = attribute(main, kAXChildrenAttribute) as? [AXUIElement] else { return nil }
            let sheets = children.filter { role($0) == kAXSheetRole }
            return sheets.count == 1 ? sheets[0] : nil
        }
        try press(31, .maskCommand) // Cmd-O
        // Remote open panels can expose the buttons only under an AXGroup.
        // Never enumerate the browser, file table or sidebar.
        func buttons(_ panel: AXUIElement) -> (open: AXUIElement, cancel: AXUIElement)? {
            var queue = [panel]
            var cancel: AXUIElement?
            var open: AXUIElement?
            var seen = 0
            while let group = queue.popLast(), seen < 32 {
                seen += 1
                let children = attribute(group, kAXChildrenAttribute) as? [AXUIElement] ?? []
                for child in children.prefix(48) {
                    switch attribute(child, kAXRoleAttribute) as? String {
                    case kAXGroupRole, kAXSplitGroupRole: queue.append(child)
                    case kAXButtonRole:
                        switch attribute(child, kAXTitleAttribute) as? String {
                        case "Open", "打开": open = child
                        case "Cancel", "取消": cancel = child
                        default: break
                        }
                    default: break
                    }
                }
            }
            guard let open, let cancel, owned(panel), owned(open), owned(cancel) else { return nil }
            return (open, cancel)
        }
        let chooser: AXUIElement = try waitFor("file chooser") {
            guard let dialog = panel(), buttons(dialog) != nil else { return nil }
            return dialog
        }
        try checkWindow()
        guard panel() == chooser, let controls = buttons(chooser) else { throw Failure("File chooser changed") }
        if let input {
            // Follow only the focused control's ancestors, never file rows or suggestions.
            func belongs(_ child: AXUIElement, to parent: AXUIElement) -> Bool {
                var cursor = child
                for _ in 0..<12 {
                    guard owned(cursor) else { return false }
                    if cursor == parent { return true }
                    guard let next = element(cursor, kAXParentAttribute) else { return false }
                    cursor = next
                }
                return false
            }
            func focusedControl() throws -> AXUIElement? {
                try checkWindow()
                guard panel() == chooser, app.isActive,
                      let focused = element(axApp, kAXFocusedUIElementAttribute), belongs(focused, to: chooser) else { return nil }
                return focused
            }
            _ = app.activate(options: [])
            let initial = try waitFor("focused file chooser") { try focusedControl() }
            guard [kAXOutlineRole, kAXTableRole, kAXBrowserRole].contains(role(initial) ?? ""),
                  attribute(controls.open, kAXEnabledAttribute) as? Bool == false,
                  element(axApp, kAXFocusedWindowAttribute) == chooser || role(chooser) == kAXSheetRole else {
                throw Failure("Expected an unselected file chooser")
            }
            print("Native Cmd-O chooser verified, requesting Go to Folder")
            try sendKey(5, [.maskCommand, .maskShift]) // Cmd-Shift-G, never sent to the system panel service.
            let field: AXUIElement = try waitFor("a verified Go to Folder field in the Studio chooser") {
                guard let field = try focusedControl(), role(field) == kAXTextFieldRole,
                      attribute(field, kAXSubroleAttribute) as? String != kAXSearchFieldSubrole,
                      let sheets = attribute(chooser, kAXChildrenAttribute) as? [AXUIElement] else { return nil }
                let pathSheets = sheets.filter { role($0) == kAXSheetRole && belongs(field, to: $0) }
                return pathSheets.count == 1 ? field : nil
            }
            guard try focusedControl() == field,
                  AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, input.path as CFString) == .success,
                  attribute(field, kAXValueAttribute) as? String == input.path,
                  try focusedControl() == field else { throw Failure("Could not verify the exact fixture path") }
            try sendKey(36) // Return only in the verified path sheet, never to open the selection.
            func selectedFixture() throws -> Bool {
                guard let list = try focusedControl(), list == initial,
                      attribute(controls.open, kAXEnabledAttribute) as? Bool == true,
                      let selection = attribute(list, kAXSelectedRowsAttribute) as? [AXUIElement],
                      selection.count == 1, owned(selection[0]) else { return false }
                let url = attribute(selection[0], kAXURLAttribute)
                return (url as? URL)?.absoluteString == input.absoluteString || url as? String == input.absoluteString ||
                    attribute(selection[0], kAXFilenameAttribute) as? String == input.path
            }
            _ = try waitFor("exact selected fixture URL") { try selectedFixture() ? true : nil }
            guard buttons(chooser)?.open == controls.open, input.resolvingSymlinksInPath().path == input.path,
                  try input.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile == true,
                  try selectedFixture(), AXUIElementPerformAction(controls.open, kAXPressAction as CFString) == .success else {
                throw Failure("Could not verify and open TrailBook Mixed")
            }
            _ = try waitFor("closed chooser after Open") { axWindow() == main ? true : nil }
            try expect("TrailBook architecture dialog", ["选择目标架构", input.lastPathComponent, "x86_64", "arm64", "取消"])
            try press(53) // Escape cancels the architecture dialog without starting analysis.
            try expect("welcome after cancelling architecture selection", ["开始分析", "打开文件"])
            print("Native TrailBook Mixed architecture dialog verified and cancelled")
            return
        }
        guard AXUIElementPerformAction(controls.cancel, kAXPressAction as CFString) == .success else {
            throw Failure("Could not cancel the file chooser")
        }
        _ = try waitFor("closed chooser") { axWindow() == main ? true : nil }
        try expect("welcome after cancellation", ["开始分析", "打开文件"])
        print("Native chooser displayed and cancelled")
    }
    if options.contains("--picker") { try picker(nil) }
    if let fixture { try picker(fixture) }
}

do { try run() } catch { print(error); exit(1) }
