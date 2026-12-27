// A resource's page, drawn by Chromium (VimpCef.mm), and what the game's keys and mouse do in it.
import AppKit

final class Page: NSObject, VimpCefOwner {
    let name: String
    let personal: Bool
    let layer = Layer()
    unowned let host: Host
    var ready = false
    var waiting: [String] = []  // messages (JSON) for a page that is still loading
    private var web: VimpCefView?
    private lazy var hands = Hands(self)
    private var typed: (vk: Int, code: String, mods: Int)?  // the last key down: whose character comes next

    init(host: Host, name: String, personal: Bool, order: Int) {
        self.host = host
        self.name = name
        self.personal = personal
        super.init()
        layer.z = personal ? order - 1_000_000 : order
        layer.autoresizingMask = [.width, .height]
    }

    /// What takes the keyboard when the page's window does (window mode).
    var view: NSView { hands }

    func load(_ path: String) {
        var parts = URLComponents()
        parts.scheme = personal ? "nuip" : "nui"
        parts.host = name.lowercased()
        parts.path = "/" + path
        guard let url = parts.url?.absoluteString else { return }
        let script = personal ? nil : host.pageScript.replacingOccurrences(of: "__RES__", with: js(name))
        let view = VimpCefView(owner: self, scheme: personal ? "nuip" : "nui", script: script, url: url)
        view.autoresizingMask = [.width, .height]
        view.frame = layer.bounds
        layer.addSubview(view)
        web = view
        hands.frame = layer.bounds
        layer.addSubview(hands)
    }

    func run(_ script: String) { web?.run(script) }
    func close() { web?.close() }
    func shown(_ on: Bool) { web?.shown(on && !layer.isHidden) }
    func focus(_ on: Bool) { web?.focus(on) }
    func inspect() { web?.openDevTools() }
    func picture(_ done: @escaping (NSBitmapImageRep?) -> Void) { done(web?.picture()) }
    var pictures: Int { Int(web?.pictures ?? 0) }

    // MARK: what Chromium says

    func cefAnswer(_ url: URL, range: String?) -> VimpCefAnswer {
        let file = host.answer(url, range: range)
        let answer = VimpCefAnswer()
        answer.status = file.status
        answer.headers = file.headers
        answer.body = file.data
        return answer
    }

    func cefTold(_ json: String, mainFrame: Bool) {
        guard let body = (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any] else { return }
        told(body, mainFrame: mainFrame)
    }

    func cefOpenOutside(_ url: String) { host.openOutside(url) }
    func cefLoaded() { nowReady() }
    func cefNote(_ text: String) { say("page \(name): \(text)") }
    func cefRendererGone() {
        say("page \(name): its Chromium process ended; loading it again")
        ready = false
        web?.reload()
    }

    // MARK: input. Chromium gets real events for all of it, so a page cannot tell them from a browser's.

    /// cef_event_flags_t of the game's modifiers and of the buttons that are down (1 left, 2 right, 4 middle).
    private func flags(_ mods: Int, _ buttons: Int) -> UInt32 {
        var f: UInt32 = 0
        if mods & 8 != 0 { f |= 1 << 1 }     // shift
        if mods & 2 != 0 { f |= 1 << 2 }     // control
        if mods & 1 != 0 { f |= 1 << 3 }     // alt
        if mods & 4 != 0 { f |= 1 << 7 }     // command
        if buttons & 1 != 0 { f |= 1 << 4 }
        if buttons & 4 != 0 { f |= 1 << 5 }
        if buttons & 2 != 0 { f |= 1 << 6 }
        return f
    }

    func moved(_ x: Int32, _ y: Int32, mods: Int, buttons: Int) { web?.mouseMoveX(x, y: y, flags: flags(mods, buttons)) }

    /// `button` as the game says it: 0 left, 1 right, 2 middle. The side buttons have no CEF event.
    func pressed(_ button: Int, down: Bool, clicks: Int, _ x: Int32, _ y: Int32, mods: Int, buttons: Int) {
        guard button <= 2 else { return }
        web?.mouseButton([0, 2, 1][button], down: down, clicks: Int32(clicks), x: x, y: y, flags: flags(mods, buttons))
    }

    /// Page pixels, positive down and to the right, as the DOM counts. Chromium's own count is the other way round.
    func wheeled(_ x: Int32, _ y: Int32, dx: Double, dy: Double, mods: Int) {
        web?.wheelX(x, y: y, dx: Int32(-dx), dy: Int32(-dy), flags: flags(mods, 0))
    }

    func key(down: Bool, vk rawKey: Int, char: Int, mods: Int, again: Bool, code: String) {
        // Left and right Shift, Control and Alt are one key each to a page; `code` says which it was.
        let vk = [160: 16, 161: 16, 162: 17, 163: 17, 164: 18, 165: 18][rawKey] ?? rawKey
        var event: [String: Any] = [
            "type": down ? "rawKeyDown" : "keyUp", "modifiers": mods, "windowsVirtualKeyCode": vk, "code": code,
            "key": keyName(vk, char, mods), "autoRepeat": down && again, "isKeypad": code.hasPrefix("Numpad"),
        ]
        if down {
            typed = (vk, code, mods)
            if let command = command(vk, mods) { event["commands"] = [command] }
        }
        web?.key(event)
    }

    /// The character of the key that went down before. Chromium drops it if the page refused that key.
    func text(_ text: String, mods: Int) {
        // Control with a letter is a command, which `key` already gave. AltGr is Control and Alt, and types.
        if mods & 4 != 0 || (mods & 2 != 0 && mods & 1 == 0) { return }
        web?.key(["type": "char", "modifiers": mods & 8, "text": text, "unmodifiedText": text, "key": text == "\r" ? "Enter" : text,
                  "windowsVirtualKeyCode": typed?.vk ?? 0, "code": typed?.code ?? ""])
    }

    private func keyName(_ vk: Int, _ char: Int, _ mods: Int) -> String {
        let named: [Int: String] = [
            8: "Backspace", 9: "Tab", 13: "Enter", 16: "Shift", 17: "Control", 18: "Alt", 19: "Pause", 20: "CapsLock", 27: "Escape",
            33: "PageUp", 34: "PageDown", 35: "End", 36: "Home", 37: "ArrowLeft", 38: "ArrowUp", 39: "ArrowRight", 40: "ArrowDown",
            44: "PrintScreen", 45: "Insert", 46: "Delete", 91: "Meta", 92: "Meta", 93: "ContextMenu", 144: "NumLock", 145: "ScrollLock",
        ]
        if let name = named[vk] { return name }
        if (112...135).contains(vk) { return "F\(vk - 111)" }
        if char >= 32 && char != 127, let c = UnicodeScalar(char) { return String(Character(c)) }
        if (65...90).contains(vk) || (48...57).contains(vk), let c = UnicodeScalar(vk) {
            return mods & 8 != 0 ? String(Character(c)) : String(Character(c)).lowercased()
        }
        if (96...105).contains(vk) { return String(vk - 96) }
        return vk == 32 ? " " : "Unidentified"
    }

    /// What the key does in a text field. On a Mac Chromium leaves that to AppKit, which never sees these keys. The
    /// player has Windows' keys: Control for commands, and Control with an arrow for a word.
    private func command(_ vk: Int, _ mods: Int) -> String? {
        let select = mods & 8 != 0, control = mods & 6 != 0
        if mods & 1 != 0 { return nil }
        let ending = select ? "AndModifySelection" : ""
        switch vk {
        case 8: return control ? "deleteWordBackward" : "deleteBackward"
        case 46: return control ? "deleteWordForward" : "deleteForward"
        case 37: return (control ? "moveWordLeft" : "moveLeft") + ending
        case 39: return (control ? "moveWordRight" : "moveRight") + ending
        case 38: return "moveUp" + ending
        case 40: return "moveDown" + ending
        case 36: return (control ? "moveToBeginningOfDocument" : "moveToBeginningOfLine") + ending
        case 35: return (control ? "moveToEndOfDocument" : "moveToEndOfLine") + ending
        case 65 where control: return "selectAll"
        case 67 where control: return "copy"
        case 86 where control: return "paste"
        case 88 where control: return "cut"
        case 89 where control: return "redo"
        case 90 where control: return select ? "redo" : "undo"
        default: return nil
        }
    }
}

/// Window mode: the game does not hand its input over, so the page's window has the keyboard and the mouse itself.
/// Chromium draws off-screen and has no view of its own to get them; this one, over the picture, passes them on in the
/// game's terms. In the in-game mode the window lets everything through and nothing arrives here.
final class Hands: NSView, NSTextInputClient {
    private unowned let page: Page
    private var composing = false  // a dead key waits for its letter
    private var held: NSEvent.ModifierFlags = []

    init(_ page: Page) {
        self.page = page
        super.init(frame: .zero)
        autoresizingMask = [.width, .height]
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseMoved, .activeAlways, .inVisibleRect], owner: self))
    }
    required init?(coder: NSCoder) { nil }

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    private func mods(_ e: NSEvent) -> Int {
        let f = e.modifierFlags
        return (f.contains(.option) ? 1 : 0) | (f.contains(.control) ? 2 : 0) | (f.contains(.command) ? 4 : 0) | (f.contains(.shift) ? 8 : 0)
    }
    private func at(_ e: NSEvent) -> (Int32, Int32) {
        let p = convert(e.locationInWindow, from: nil)
        return (Int32(p.x), Int32(p.y))
    }
    private func move(_ e: NSEvent) {
        let (x, y) = at(e)
        page.moved(x, y, mods: mods(e), buttons: NSEvent.pressedMouseButtons & 7)
    }
    private func press(_ e: NSEvent, _ down: Bool) {
        let (x, y) = at(e)
        page.pressed(e.buttonNumber, down: down, clicks: e.clickCount, x, y, mods: mods(e), buttons: NSEvent.pressedMouseButtons & 7)
    }
    override func mouseMoved(with e: NSEvent) { move(e) }
    override func mouseDragged(with e: NSEvent) { move(e) }
    override func rightMouseDragged(with e: NSEvent) { move(e) }
    override func otherMouseDragged(with e: NSEvent) { move(e) }
    override func mouseDown(with e: NSEvent) { press(e, true) }
    override func mouseUp(with e: NSEvent) { press(e, false) }
    override func rightMouseDown(with e: NSEvent) { press(e, true) }
    override func rightMouseUp(with e: NSEvent) { press(e, false) }
    override func otherMouseDown(with e: NSEvent) { press(e, true) }
    override func otherMouseUp(with e: NSEvent) { press(e, false) }
    override func scrollWheel(with e: NSEvent) {
        let (x, y) = at(e), notch = e.hasPreciseScrollingDeltas ? 1.0 : 40.0
        page.wheeled(x, y, dx: -e.scrollingDeltaX * notch, dy: -e.scrollingDeltaY * notch, mods: mods(e))
    }

    private func key(_ e: NSEvent, down: Bool) {
        guard let (vk, code) = Self.keys[e.keyCode] else { return }
        let typed = e.type == .flagsChanged ? 0 : e.characters?.unicodeScalars.first.map { Int($0.value) } ?? 0
        page.key(down: down, vk: vk, char: typed < 0xF700 ? typed : 0, mods: mods(e), again: e.type == .keyDown && e.isARepeat, code: code)
    }
    override func keyDown(with e: NSEvent) {
        key(e, down: true)
        if !e.modifierFlags.contains(.command) { interpretKeyEvents([e]) }
    }
    override func keyUp(with e: NSEvent) { key(e, down: false) }
    override func performKeyEquivalent(with e: NSEvent) -> Bool {
        guard e.type == .keyDown, window?.isKeyWindow == true, window?.firstResponder === self else { return false }
        keyDown(with: e)
        return true
    }
    override func flagsChanged(with e: NSEvent) {
        let now = e.modifierFlags.intersection([.shift, .control, .option, .command])
        // Which one changed is the event's key; more of them than before means that it went down.
        key(e, down: now.rawValue.nonzeroBitCount > held.rawValue.nonzeroBitCount)
        held = now
    }

    // The characters: AppKit puts dead keys and their letters together.
    func insertText(_ string: Any, replacementRange: NSRange) {
        composing = false
        let text = (string as? NSAttributedString)?.string ?? string as? String ?? ""
        for c in text { page.text(String(c), mods: 0) }
    }
    override func doCommand(by selector: Selector) {
        if selector == #selector(insertNewline(_:)) { page.text("\r", mods: 0) }
    }
    func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) { composing = true }
    func unmarkText() { composing = false }
    func hasMarkedText() -> Bool { composing }
    func markedRange() -> NSRange { NSRange(location: composing ? 0 : NSNotFound, length: composing ? 1 : 0) }
    func selectedRange() -> NSRange { NSRange(location: 0, length: 0) }
    func validAttributesForMarkedText() -> [NSAttributedString.Key] { [] }
    func attributedSubstring(forProposedRange range: NSRange, actualRange: NSRangePointer?) -> NSAttributedString? { nil }
    func characterIndex(for point: NSPoint) -> Int { 0 }
    func firstRect(forCharacterRange range: NSRange, actualRange: NSRangePointer?) -> NSRect { window?.frame ?? .zero }

    /// The Mac's key codes (HIToolbox's Events.h) as Windows virtual keys and the DOM's names for the physical keys.
    private static let keys: [UInt16: (Int, String)] = {
        var all: [UInt16: (Int, String)] = [
            18: (49, "Digit1"), 19: (50, "Digit2"), 20: (51, "Digit3"), 21: (52, "Digit4"), 23: (53, "Digit5"), 22: (54, "Digit6"),
            26: (55, "Digit7"), 28: (56, "Digit8"), 25: (57, "Digit9"), 29: (48, "Digit0"),
            27: (189, "Minus"), 24: (187, "Equal"), 33: (219, "BracketLeft"), 30: (221, "BracketRight"), 42: (220, "Backslash"),
            41: (186, "Semicolon"), 39: (222, "Quote"), 50: (192, "Backquote"), 43: (188, "Comma"), 47: (190, "Period"), 44: (191, "Slash"),
            10: (226, "IntlBackslash"), 36: (13, "Enter"), 76: (13, "NumpadEnter"), 48: (9, "Tab"), 49: (32, "Space"), 51: (8, "Backspace"),
            117: (46, "Delete"), 53: (27, "Escape"), 115: (36, "Home"), 119: (35, "End"), 116: (33, "PageUp"), 121: (34, "PageDown"),
            123: (37, "ArrowLeft"), 124: (39, "ArrowRight"), 125: (40, "ArrowDown"), 126: (38, "ArrowUp"), 57: (20, "CapsLock"),
            56: (160, "ShiftLeft"), 60: (161, "ShiftRight"), 59: (162, "ControlLeft"), 62: (163, "ControlRight"),
            58: (164, "AltLeft"), 61: (165, "AltRight"), 55: (91, "MetaLeft"), 54: (92, "MetaRight"),
            65: (110, "NumpadDecimal"), 67: (106, "NumpadMultiply"), 69: (107, "NumpadAdd"), 75: (111, "NumpadDivide"), 78: (109, "NumpadSubtract"),
        ]
        let letters: [(UInt16, Character)] = [
            (0, "A"), (11, "B"), (8, "C"), (2, "D"), (14, "E"), (3, "F"), (5, "G"), (4, "H"), (34, "I"), (38, "J"), (40, "K"), (37, "L"), (46, "M"),
            (45, "N"), (31, "O"), (35, "P"), (12, "Q"), (15, "R"), (1, "S"), (17, "T"), (32, "U"), (9, "V"), (13, "W"), (7, "X"), (16, "Y"), (6, "Z"),
        ]
        for (key, letter) in letters { all[key] = (Int(letter.asciiValue!), "Key\(letter)") }
        for (n, key) in ([82, 83, 84, 85, 86, 87, 88, 89, 91, 92] as [UInt16]).enumerated() { all[key] = (96 + n, "Numpad\(n)") }
        for (n, key) in ([122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111] as [UInt16]).enumerated() { all[key] = (112 + n, "F\(n + 1)") }
        return all
    }()
}
