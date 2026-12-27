// A resource's page drawn by Chromium (CEF): the same Page that Host.swift has for WebKit. Only in the CEF build of
// the host (cef/build.sh).
import AppKit

final class Page: NSObject, VimpCefOwner {
    let name: String
    let personal: Bool
    let layer = Layer()
    unowned let host: Host
    var ready = false
    var waiting: [String] = []  // messages (JSON) for a page that is still loading
    private var web: VimpCefView?
    private var typed: (vk: Int, code: String, mods: Int)?  // the last key down: whose character comes next

    init(host: Host, name: String, personal: Bool, order: Int) {
        self.host = host
        self.name = name
        self.personal = personal
        super.init()
        layer.z = personal ? order - 1_000_000 : order
        layer.autoresizingMask = [.width, .height]
    }

    var view: NSView? { web }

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
    }

    func run(_ script: String) { web?.run(script) }
    func close() { web?.close() }
    func shown(_ on: Bool) { web?.shown(on && !layer.isHidden) }
    func focus(_ on: Bool) { web?.focus(on) }
    func inspect() { web?.openDevTools() }
    func picture(_ done: @escaping (NSBitmapImageRep?) -> Void) { done(web?.picture()) }
    var pictures: Int { Int(web?.pictures ?? 0) }
    var copying: Double { web?.copying ?? 0 }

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
