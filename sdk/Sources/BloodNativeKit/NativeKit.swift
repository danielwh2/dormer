import CBloodNativeKit
import AppKit

public struct NativeKitError: LocalizedError {
    public let tool: String
    public let message: String
    public let code: String

    init(tool: String, message: String, code: String = "client") {
        self.tool = tool
        self.message = message
        self.code = code
    }

    public var errorDescription: String? { "\(tool): \(message)" }
}

/// A synchronous bridge to the process-wide Blood runtime. Calls pump AppKit events.
@MainActor
public enum NativeKit {
    private static var active = false

    private static func request(_ tool: String, _ arguments: [String: Any]) throws -> Any {
        func failure(_ message: String) -> NativeKitError {
            NativeKitError(tool: tool, message: message)
        }
        guard !active else { throw failure("Reentrant call on the main thread") }
        guard JSONSerialization.isValidJSONObject(arguments) else { throw failure("Expected JSON arguments") }
        active = true
        defer { active = false }
        let bytes = try JSONSerialization.data(withJSONObject: arguments)
        let count = Array(tool.utf8).withUnsafeBufferPointer { name in
            bytes.withUnsafeBytes { input in
                bnk_call(name.baseAddress, name.count, input.bindMemory(to: UInt8.self).baseAddress, input.count, nil, 0)
            }
        }
        guard count > 0, let size = Int(exactly: count) else {
            throw failure(blood_last_trap_msg().map { String(cString: $0) } ?? "Native call failed")
        }
        // Read the pending response exactly once. Reissuing the command could repeat side effects.
        var data = Data(count: size)
        let read = data.withUnsafeMutableBytes { output in
            bnk_read(output.bindMemory(to: UInt8.self).baseAddress, size)
        }
        guard read == count else { throw failure("Response expired") }
        let result = try JSONSerialization.jsonObject(with: data)
        if let body = result as? [String: Any], let message = body["error"] as? String {
            throw NativeKitError(tool: tool, message: message, code: body["code"] as? String ?? "operation_failed")
        }
        return result
    }

    /// An embedded Scene view is detached when its owning tab closes.
    public static func sceneView(tabID: String = "default") throws -> NSView {
        let address = Array(tabID.utf8).withUnsafeBufferPointer { bnk_scene_view($0.baseAddress, $0.count) }
        guard let pointer = UnsafeRawPointer(bitPattern: UInt(address)) else {
            throw NativeKitError(tool: "sceneView", message: "Expected an open Scene tab on the main thread")
        }
        return Unmanaged<NSView>.fromOpaque(pointer).takeUnretainedValue()
    }

    public static func tools() throws -> [[String: Any]] {
        guard let tools = try request("list", [:]) as? [[String: Any]] else {
            throw NativeKitError(tool: "list", message: "Invalid catalog")
        }
        return tools
    }

    /// Invoke any tool in the catalog using its JSON-compatible arguments.
    @discardableResult
    public static func call(_ tool: String, _ arguments: [String: Any] = [:]) throws -> [String: Any] {
        guard tool != "list", let result = try request(tool, arguments) as? [String: Any] else {
            throw NativeKitError(tool: tool, message: "Expected a tool result. Use tools() for the catalog.")
        }
        return result
    }
}
