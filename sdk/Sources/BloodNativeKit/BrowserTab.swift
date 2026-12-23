import AppKit
import CBloodNativeKit
import WebKit

/// Owns one tab in the process-wide runtime. Retain the tab while displaying its view.
@MainActor
public final class BrowserTab {
    public let id: String
    public private(set) var view: WKWebView?

    public init(url: URL, width: Int = 1024, height: Int = 768, root: URL? = nil,
                profile: UUID? = nil, lockOrigin: Bool = false) throws {
        let key = UUID().uuidString
        var args: [String: Any] = ["tabId": key, "url": url.absoluteString, "width": width,
                                   "height": height, "lockOrigin": lockOrigin]
        if let root {
            guard root.isFileURL else { throw NativeKitError(tool: "preview_open", message: "Expected a directory URL") }
            args["root"] = root.path
        }
        if let profile { args["profile"] = profile.uuidString }
        try NativeKit.call("preview_open", args)
        let address = Array(key.utf8).withUnsafeBufferPointer { bnk_view($0.baseAddress, $0.count) }
        guard let pointer = UnsafeRawPointer(bitPattern: UInt(address)) else {
            _ = try? NativeKit.call("preview_close", ["tabId": key])
            throw NativeKitError(tool: "preview_open", message: "Missing native view")
        }
        id = key
        view = Unmanaged<WKWebView>.fromOpaque(pointer).takeUnretainedValue()
    }

    public func attach(to container: NSView) throws {
        guard let view else { throw NativeKitError(tool: "attach", message: "Tab is closed") }
        mount(view, in: container)
    }

    func mount(_ view: WKWebView, in container: NSView) {
        view.removeFromSuperview()
        view.frame = container.bounds
        view.autoresizingMask = [.width, .height]
        container.addSubview(view)
    }

    /// Bind the tab ID automatically when using the full preview tool catalog.
    @discardableResult
    public func call(_ tool: String, _ arguments: [String: Any] = [:]) throws -> [String: Any] {
        guard view != nil else { throw NativeKitError(tool: tool, message: "Tab is closed") }
        guard tool.hasPrefix("preview_"), tool != "preview_open", tool != "preview_close" else {
            throw NativeKitError(tool: tool, message: "Expected an operation on an existing tab")
        }
        var args = arguments
        args["tabId"] = id
        return try NativeKit.call(tool, args)
    }

    public func navigate(to url: URL) throws {
        try call("preview_navigate", ["url": url.absoluteString])
    }

    public func capturePNG() throws -> Data {
        let result = try call("preview_capture")
        guard let image = result["screenshot"] as? [String: Any], let encoded = image["data"] as? String,
              let data = Data(base64Encoded: encoded) else {
            throw NativeKitError(tool: "preview_capture", message: "Invalid inline PNG")
        }
        return data
    }

    /// Close deterministically before releasing the owning window or controller.
    public func close() throws {
        guard view != nil else { return }
        try NativeKit.call("preview_close", ["tabId": id])
        view = nil
    }

    deinit {
        let key = id
        if view != nil {
            Task { @MainActor in _ = try? NativeKit.call("preview_close", ["tabId": key]) }
        }
    }
}
