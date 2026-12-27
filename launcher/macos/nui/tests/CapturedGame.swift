// A window that treats the mouse as WinMac's does, for host_page.py: a click inside hides and pins the Mac's cursor, and
// only losing the keyboard lets it go. It says each change on its standard output and ends with its standard input.
// Its program must be named wine..., as the page host looks for the game by that.
import AppKit

final class GameWindow: NSWindow { override var canBecomeKey: Bool { true } }

let numbers = CommandLine.arguments.dropFirst().compactMap { Int($0) }  // x y w h from the screen's top left
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let screen = NSScreen.screens[0].frame
let window = GameWindow(contentRect: NSRect(x: numbers[0], y: Int(screen.height) - numbers[1] - numbers[3], width: numbers[2], height: numbers[3]),
                        styleMask: [.borderless], backing: .buffered, defer: false)
window.backgroundColor = .darkGray
var captured = false

func say(_ text: String) { print(text); fflush(stdout) }
func capture(_ on: Bool) {
    guard on != captured else { return }
    captured = on
    CGAssociateMouseAndMouseCursorPosition(on ? 0 : 1)
    if on { NSCursor.hide() } else { NSCursor.unhide() }
    say(on ? "captured" : "free")
}
let center = NotificationCenter.default
center.addObserver(forName: NSApplication.didResignActiveNotification, object: nil, queue: .main) { _ in capture(false) }
center.addObserver(forName: NSWindow.didResignKeyNotification, object: window, queue: .main) { _ in capture(false) }
center.addObserver(forName: NSWindow.didBecomeKeyNotification, object: window, queue: .main) { _ in say("key") }
NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown]) { event in
    if event.window === window, window.isKeyWindow, app.isActive { capture(true) }
    return event
}
Thread.detachNewThread {
    while readLine() != nil {}
    exit(0)
}
DispatchQueue.main.async {
    app.activate(ignoringOtherApps: true)
    window.makeKeyAndOrderFront(nil)
}
app.run()
