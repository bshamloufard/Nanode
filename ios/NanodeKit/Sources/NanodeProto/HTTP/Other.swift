import Foundation

// The error body, health and push payloads.

/// Every API error: `{"error": {"code", "message"}}`.
public struct ErrorResponse: Codable, Hashable, Sendable {
    public var error: ErrorInfo

    public init(error: ErrorInfo) { self.error = error }
    public init(code: ErrorCode, message: String) { error = ErrorInfo(code: code, message: message) }
}

/// `GET /healthz`.
public struct Health: Codable, Hashable, Sendable {
    public var ok: Bool
    public var version: String

    public init(ok: Bool, version: String) {
        self.ok = ok
        self.version = version
    }
}

/// Why a push was sent.
public struct PushKind: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let turnDone: Self = "turn_done"
    public static let needsInput: Self = "needs_input"
    public static let artifact: Self = "artifact"

    public static let known: [Self] = [.turnDone, .needsInput, .artifact]
}

/// The Nanode fields of an APNs push, top-level keys beside `aps`.
public struct PushPayload: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    /// The event the push is about.
    public var seq: Int64
    public var kind: PushKind

    public init(threadID: UUIDString, seq: Int64, kind: PushKind) {
        self.threadID = threadID
        self.seq = seq
        self.kind = kind
    }

    /// Read from a notification's `userInfo`; `nil` when the keys are not there.
    public init?(userInfo: [AnyHashable: Any]) {
        guard let t = userInfo["thread_id"] as? String, let id = UUIDString(t), let kind = userInfo["kind"] as? String
        else { return nil }
        let seq: Int64
        if let n = userInfo["seq"] as? NSNumber {
            seq = n.int64Value
        } else if let s = userInfo["seq"] as? String, let n = Int64(s) {
            seq = n
        } else {
            return nil
        }
        self.init(threadID: id, seq: seq, kind: PushKind(rawValue: kind))
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case seq, kind
    }
}
