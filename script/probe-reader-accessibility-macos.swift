import ApplicationServices
import Darwin
import Foundation

struct Failure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

func require(_ condition: @autoclosure () -> Bool, _ message: String) throws {
    if !condition() { throw Failure(message) }
}

func wait<T>(_ name: String, attempts: Int = 100, _ query: () -> T?) throws -> T {
    for _ in 0..<attempts {
        if let result = query() { return result }
        Thread.sleep(forTimeInterval: 0.1)
    }
    throw Failure("Timed out waiting for \(name)")
}

func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
}

func parameter(_ element: AXUIElement, _ name: String, _ parameter: CFTypeRef) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyParameterizedAttributeValue(element, name as CFString, parameter, &value) == .success
        ? value : nil
}

func range(_ location: Int, _ length: Int) -> AXValue {
    var value = CFRange(location: location, length: length)
    return AXValueCreate(.cfRange, &value)!
}

func nodes(_ element: AXUIElement, depth: Int = 0) -> [AXUIElement] {
    if depth >= 18 { return [element] }
    let children = attribute(element, "AXChildren") as? [AXUIElement] ?? []
    return [element] + children.flatMap { nodes($0, depth: depth + 1) }
}

func find(_ root: AXUIElement, _ name: String, role: String? = nil) -> AXUIElement? {
    nodes(root).first { node in
        if let role, attribute(node, "AXRole") as? String != role { return false }
        return ["AXIdentifier", "AXTitle", "AXDescription"].contains { attribute(node, $0) as? String == name }
    }
}

func press(_ root: AXUIElement, _ name: String, role: String? = nil) throws {
    let element = try wait(name) { find(root, name, role: role) }
    try press(element, name: name)
}

func press(_ element: AXUIElement, name: String) throws {
    let status = AXUIElementPerformAction(element, "AXPress" as CFString)
    try require(status == .success, "AXPress on \(name) returned \(status.rawValue)")
}

func pressRibbon(_ window: AXUIElement, _ name: String) throws {
    if find(window, name, role: "AXButton") != nil {
        try press(window, name, role: "AXButton")
    } else {
        try press(window, "More Ribbon Commands", role: "AXButton")
        try press(window, name, role: "AXMenuItem")
    }
}

func pageText(_ page: AXUIElement) -> String? {
    guard let count = attribute(page, "AXNumberOfCharacters") as? Int, count > 0 else { return nil }
    return parameter(page, "AXStringForRange", range(0, count)) as? String
}

func firstGlyph(_ page: AXUIElement) -> CGRect? {
    guard let value = parameter(page, "AXBoundsForRange", range(0, 1)),
          CFGetTypeID(value) == AXValueGetTypeID() else { return nil }
    var rect = CGRect.zero
    guard AXValueGetValue(value as! AXValue, .cgRect, &rect), !rect.isEmpty else { return nil }
    return rect
}

struct Tree {
    let nodes: [String: [String: Any]]
    let focus: String?

    init?(_ profile: URL) {
        guard let data = try? Data(contentsOf: profile.appendingPathComponent("accesskit.json")),
              let tree = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let nodes = tree["nodes"] as? [String: [String: Any]] else { return nil }
        self.nodes = nodes
        self.focus = tree["active_descendant_focus"] as? String
    }

    var documents: [[String: Any]] { nodes.values.filter { role($0) == "Document" } }
    var focusedPage: String? { focus.flatMap { nodes[$0] }.flatMap { aria($0)["label"] as? String } }
    func aria(_ node: [String: Any]) -> [String: Any] { node["aria"] as? [String: Any] ?? [:] }
    func role(_ node: [String: Any]) -> String? { aria(node)["role"] as? String }
}

func checkPage(_ window: AXUIElement, profile: URL, _ page: Int, text: String, attempts: Int = 100) throws -> (AXUIElement, String) {
    let element = try wait("page \(page) with expected native text", attempts: attempts) {
        guard let node = find(window, "pdf-page-\(page)"), pageText(node) == text else { return nil as AXUIElement? }
        return node
    }
    var settable = DarwinBoolean(false)
    _ = AXUIElementIsAttributeSettable(element, "AXValue" as CFString, &settable)
    try require(!settable.boolValue, "Page value is editable")
    try require(attribute(element, "AXSubrole") as? String == "AXDocument", "Unexpected page role")
    let id = try wait("stable tree identity for page \(page)") {
        guard let tree = Tree(profile) else { return nil as String? }
        return tree.documents.first { tree.aria($0)["label"] as? String == "Page \(page)" }?["accesskit_id"] as? String
    }
    print("Page \(page): read-only AXDocument, \(text.utf16.count) UTF-16 units, AccessKit ID \(id)")
    return (element, id)
}

func checkEmptyPage(_ window: AXUIElement, profile: URL) throws {
    _ = try wait("empty page 2 and returned focus") {
        guard let tree = Tree(profile), tree.focusedPage == "Page 2",
              let page = tree.documents.first(where: { tree.aria($0)["label"] as? String == "Page 2" }),
              tree.aria(page)["description"] as? String == "This page has no readable text." else { return nil as Bool? }
        return true
    }
    _ = try wait("Make searchable action on the empty page") { find(window, "Make searchable", role: "AXButton") }
    print("Page 2: empty-text description and Make searchable action, focus returned to page")
}

func verify(_ window: AXUIElement, profile: URL) throws {
    try press(window, "ReaderPages.pdf", role: "AXRadioButton")
    let expected = "Reader page one.\nThe second selectable line."
    let (page, stableID) = try checkPage(window, profile: profile, 1, text: expected)
    for (index, text) in ["Reader page one.\n", "The second selectable line."].enumerated() {
        let span = parameter(page, "AXRangeForLine", NSNumber(value: index))
        let actual = span.flatMap { parameter(page, "AXStringForRange", $0) } as? String
        try require(actual == text, "Line \(index) returned \(String(describing: actual))")
    }
    let initial = try wait("first glyph bounds") { firstGlyph(page) }
    try press(window, "Zoom In", role: "AXButton")
    let magnified = try wait("changed bounds after zoom") {
        firstGlyph(page).flatMap { $0.width > initial.width ? $0 : nil }
    }
    let (_, zoomedID) = try checkPage(window, profile: profile, 1, text: expected)
    try require(stableID == zoomedID, "Page ID changed on zoom")
    print("First glyph bounds before zoom \(initial), after zoom \(magnified)")

    try press(window, "View", role: "AXRadioButton")
    _ = try wait("View ribbon") { find(window, "Fit Width", role: "AXButton") }
    try pressRibbon(window, "Rotate View Clockwise")
    let rotated = try wait("rotated first glyph") {
        firstGlyph(page).flatMap { abs($0.width - magnified.height) < 1 ? $0 : nil }
    }
    let (_, rotatedID) = try checkPage(window, profile: profile, 1, text: expected)
    try require(rotatedID == stableID, "Page ID changed on rotation")
    print("First glyph bounds after rotation \(rotated)")
    try press(window, "Single Page", role: "AXButton")

    try press(window, "pdf-next-page")
    try checkEmptyPage(window, profile: profile)
    try press(window, "Make searchable", role: "AXButton")
    _ = try checkPage(window, profile: profile, 2, text: "Scanned words appear once.", attempts: 900)
    print("Make searchable exposed one copy of the OCR transcript")
    try press(window, "Edit", role: "AXRadioButton")
    let undo = try wait("enabled Undo command") {
        nodes(window).first { node in
            attribute(node, "AXRole") as? String == "AXButton" &&
                (attribute(node, "AXTitle") as? String)?.hasPrefix("Undo") == true &&
                (attribute(node, "AXEnabled") as? NSNumber)?.boolValue == true
        }
    }
    try press(undo, name: "Undo")
    try checkEmptyPage(window, profile: profile)
    print("Undo returned the page to its empty-text status")
    try press(window, "View", role: "AXRadioButton")
    try press(window, "Two Pages", role: "AXButton")
    try press(window, "pdf-previous-page")
    _ = try checkPage(window, profile: profile, 1, text: expected)

    try press(window, "Empty.pdf", role: "AXRadioButton")
    _ = try wait("no stale selectable runs in the empty tab") {
        guard let tree = Tree(profile), tree.nodes.values.allSatisfy({ tree.role($0) != "TextRun" }),
              let blank = tree.documents.first, blank["accesskit_id"] as? String != stableID else { return nil as Bool? }
        return true
    }
    try press(window, "ReaderPages.pdf", role: "AXRadioButton")
    let (_, reopenedID) = try checkPage(window, profile: profile, 1, text: expected)
    try require(reopenedID == stableID, "Page identity changed on tab return")
    for number in 2...7 {
        try press(window, "pdf-next-page")
        _ = try wait("page \(number) focus") {
            Tree(profile)?.focusedPage == "Page \(number)" ? true : nil
        }
    }
    _ = try checkPage(window, profile: profile, 7, text: "Reader page seven.\nCache boundary reached.")
    let tree = try wait("bounded page tree") { Tree(profile) }
    try require(tree.documents.count <= 3, "Too many page providers mounted")
    try require(find(window, "pdf-page-1") == nil, "First page remained mounted after the jump")
    print("Crossed the text cache boundary with \(tree.documents.count) mounted page providers")
    try press(window, "pdf-previous-page")
    try press(window, "Bookmarks", role: "AXCheckBox")
    try press(window, "Jump to page seven")
    _ = try wait("outline destination focus") { Tree(profile)?.focusedPage == "Page 7" ? true : nil }
    print("Outline AXPress returned focus to page 7")
}

func run() throws {
    print("AXIsProcessTrusted=\(AXIsProcessTrusted())")
    try require(AXIsProcessTrusted(), "AX client permission is unavailable")
    let root = URL(fileURLWithPath: FileManager.default.currentDirectoryPath).resolvingSymlinksInPath()
    let build = root.appendingPathComponent("target/debug")
    let executable = build.appendingPathComponent("pdf-reader").resolvingSymlinksInPath()
    try require(executable.deletingLastPathComponent().path == build.path &&
        FileManager.default.isExecutableFile(atPath: executable.path), "Expected worktree binary at \(executable.path)")
    let temporary = FileManager.default.temporaryDirectory.resolvingSymlinksInPath()
    let profile = temporary.appendingPathComponent("shell-ax-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: profile, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: profile) }
    let fixture = root.appendingPathComponent("apps/pdf/tests/fixtures/reader-accessibility.pdf")
    let pdf = profile.appendingPathComponent("ReaderPages.pdf")
    try FileManager.default.copyItem(at: fixture, to: pdf)
    let empty = profile.appendingPathComponent("Empty.pdf")
    var blank = "%PDF-1.4\n"
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>",
    ]
    var offsets: [Int] = []
    for (index, object) in objects.enumerated() {
        offsets.append(blank.utf8.count)
        blank += "\(index + 1) 0 obj\n\(object)\nendobj\n"
    }
    let table = blank.utf8.count
    blank += "xref\n0 4\n0000000000 65535 f \n"
    for offset in offsets { blank += String(format: "%010d 00000 n \n", offset) }
    blank += "trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n\(table)\n%%EOF\n"
    try blank.write(to: empty, atomically: true, encoding: .ascii)

    let child = Process()
    child.executableURL = executable
    child.currentDirectoryURL = profile
    var environment = ProcessInfo.processInfo.environment.filter {
        !$0.key.hasPrefix("PDF_") && !$0.key.hasPrefix("SHELL_AX_")
    }
    environment["SHELL_AX_PROFILE"] = profile.path
    child.environment = environment
    child.arguments = [pdf.path, empty.path]
    print("executable=\(executable.path) profile=\(profile.path)")
    try child.run()
    defer {
        if child.isRunning { child.terminate() }
        child.waitUntilExit()
    }
    var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
    let length = proc_pidpath(child.processIdentifier, &path, UInt32(path.count))
    let actual = String(decoding: path.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)
    try require(length > 0 && URL(fileURLWithPath: actual).resolvingSymlinksInPath().path == executable.path,
        "Unexpected executable for the child PID")
    let app = AXUIElementCreateApplication(child.processIdentifier)
    AXUIElementSetMessagingTimeout(app, 0.8)
    let window = try wait("isolated AX window") { (attribute(app, "AXWindows") as? [AXUIElement])?.first }
    try verify(window, profile: profile)
}

setvbuf(stdout, nil, _IOLBF, 0)
do {
    try run()
} catch {
    print("FAIL: \(error)")
    exit(1)
}
