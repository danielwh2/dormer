import SwiftUI
import WebKit

/// Display a live tab in SwiftUI. The caller owns the tab and closes it after removal.
@MainActor
public struct BrowserView: NSViewRepresentable {
    private let tab: BrowserTab

    public init(tab: BrowserTab) {
        self.tab = tab
    }

    public func makeNSView(context: Context) -> NSView {
        NSView()
    }

    public func updateNSView(_ container: NSView, context: Context) {
        guard container.subviews.first !== tab.view else { return }
        container.subviews.first?.removeFromSuperview()
        if let view = tab.view {
            tab.mount(view, in: container)
        }
    }
}
