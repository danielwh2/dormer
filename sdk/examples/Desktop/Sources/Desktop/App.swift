import AppKit
import BloodNativeKit
import SwiftUI

@main
@MainActor
final class Desktop: NSObject, NSWindowDelegate {
    private let window: NSWindow
    private let tab: BrowserTab

    init(url: URL) throws {
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 600),
                          styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        tab = try BrowserTab(url: url)
        super.init()
        window.title = "Blood Native Kit"
        window.delegate = self
        try tab.attach(to: window.contentView!)
    }

    func windowWillClose(_ notification: Notification) {
        NSApp.stop(nil)
    }

    static func main() throws {
        let app = NSApplication.shared
        let check = CommandLine.arguments.dropFirst().first == "--check"
        let address = check ? "about:blank" : CommandLine.arguments.dropFirst().first ?? "https://example.org/"
        guard let url = URL(string: address) else { throw URLError(.badURL) }
        let desktop = try Desktop(url: url)
        if check {
            try desktop.verify()
        } else {
            app.setActivationPolicy(.regular)
            desktop.window.center()
            desktop.window.makeKeyAndOrderFront(nil)
            app.activate()
            app.run()
        }
        try desktop.tab.close()
    }

    private func verify() throws {
        let tools = try NativeKit.tools()
        precondition(tools.contains { $0["name"] as? String == "film_frames" })
        precondition(tab.view?.superview === window.contentView)
        let result = try tab.call("preview_evaluate", ["expression": "6 * 7"])
        precondition(result["value"] as? Int == 42)
        let png = try tab.capturePNG()
        precondition(NSImage(data: png) != nil)
        let host = NSHostingView(rootView: BrowserView(tab: tab))
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        guard let view = tab.view else { preconditionFailure("Expected a live view") }
        precondition(view.isDescendant(of: host))
        try tab.close()
        precondition(tab.view == nil && view.superview == nil)
        do {
            _ = try tab.capturePNG()
            preconditionFailure("Closed tab accepted a capture")
        } catch is NativeKitError {}
        try NativeKit.call("preview_open", ["backend":"scene", "clock":"manual", "url":"about:blank"])
        let scene = try NativeKit.sceneView()
        host.addSubview(scene)
        try NativeKit.call("clock_step", ["mode":"manual", "frames":1])
        precondition(scene.superview === host && scene.layer?.contents != nil)
        try NativeKit.call("preview_close")
        precondition(scene.superview == nil && scene.layer?.contents == nil)
        print("Desktop embedding passed")
    }
}
