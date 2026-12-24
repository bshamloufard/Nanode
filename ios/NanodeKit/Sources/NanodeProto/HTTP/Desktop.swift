import Foundation

/// What a live-view URL is.
public struct LiveViewKind: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// An HTTPS page that runs a VNC viewer.
    public static let novncPage: Self = "novnc_page"
    /// A `wss` URL speaking RFB, for a native viewer.
    public static let vncWebsocket: Self = "vnc_websocket"

    public static let known: [Self] = [.novncPage, .vncWebsocket]
}

/// `POST /v1/threads/{id}/desktop/live-view`. The URL is the credential.
public struct LiveView: Codable, Hashable, Sendable {
    public var url: Secret
    public var kind: LiveViewKind
    /// At most one hour ahead.
    public var expiresAt: Timestamp

    public init(url: Secret, kind: LiveViewKind, expiresAt: Timestamp) {
        self.url = url
        self.kind = kind
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case url, kind
        case expiresAt = "expires_at"
    }
}

/// `POST /v1/threads/{id}/desktop/control`.
public struct DesktopControlRequest: Codable, Hashable, Sendable {
    public var holder: ControlHolder

    public init(holder: ControlHolder) { self.holder = holder }
}
