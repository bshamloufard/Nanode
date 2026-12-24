import Foundation

// What the client sends on the WebSocket (client-protocol.md, WebSocket;
// nanode-proto's client/ws.rs): JSON objects tagged by `op`.

/// A text frame from the client to the server.
///
/// ```swift
/// let text = try ClientMessage.subscribe(Subscribe(threadID: id, afterSeq: log.lastApplied)).jsonString()
/// ```
public enum ClientMessage: Codable, Hashable, Sendable {
    /// Foreground or background, and the thread on screen.
    case presence(Presence)
    /// Open a thread's stream.
    case subscribe(Subscribe)
    /// Close a thread's stream.
    case unsubscribe(ThreadRef)
    /// Send a message; answered by `ack` or `error`.
    case send(SendMessage)
    /// Abort the open turn.
    case abort(ThreadRef)
    /// Decide an approval.
    case approve(Approve)
    /// Open or attach a terminal; answered by `term.attached` or `error`.
    case termOpen(TermOpen)
    /// Resize an attached terminal.
    case termResize(TermResize)
    /// Detach from a terminal.
    case termDetach(TermDetach)
    /// Replace the socket's token; answered by `auth.ok`.
    case auth(Auth)
    /// Ask for a `pong`.
    case ping(Ping)
    /// An op this build does not know, with its fields (without `op`) as read.
    case unknown(op: String, fields: [String: JSONValue])

    /// Every op this build knows, in the order ws.rs lists them.
    public static let knownOps = [
        "presence", "subscribe", "unsubscribe", "send", "abort", "approve", "term.open", "term.resize",
        "term.detach", "auth", "ping",
    ]

    public var op: String {
        switch self {
        case .presence: "presence"
        case .subscribe: "subscribe"
        case .unsubscribe: "unsubscribe"
        case .send: "send"
        case .abort: "abort"
        case .approve: "approve"
        case .termOpen: "term.open"
        case .termResize: "term.resize"
        case .termDetach: "term.detach"
        case .auth: "auth"
        case .ping: "ping"
        case .unknown(let op, _): op
        }
    }

    public init(from decoder: any Decoder) throws {
        let op = try decodeOp(decoder)
        switch op {
        case "presence": self = .presence(try Presence(from: decoder))
        case "subscribe": self = .subscribe(try Subscribe(from: decoder))
        case "unsubscribe": self = .unsubscribe(try ThreadRef(from: decoder))
        case "send": self = .send(try SendMessage(from: decoder))
        case "abort": self = .abort(try ThreadRef(from: decoder))
        case "approve": self = .approve(try Approve(from: decoder))
        case "term.open": self = .termOpen(try TermOpen(from: decoder))
        case "term.resize": self = .termResize(try TermResize(from: decoder))
        case "term.detach": self = .termDetach(try TermDetach(from: decoder))
        case "auth": self = .auth(try Auth(from: decoder))
        case "ping": self = .ping(try Ping(from: decoder))
        default: self = .unknown(op: op, fields: try unknownFields(decoder))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        switch self {
        case .presence(let p): try encodeTagged(p, op: op, to: encoder)
        case .subscribe(let p): try encodeTagged(p, op: op, to: encoder)
        case .unsubscribe(let p): try encodeTagged(p, op: op, to: encoder)
        case .send(let p): try encodeTagged(p, op: op, to: encoder)
        case .abort(let p): try encodeTagged(p, op: op, to: encoder)
        case .approve(let p): try encodeTagged(p, op: op, to: encoder)
        case .termOpen(let p): try encodeTagged(p, op: op, to: encoder)
        case .termResize(let p): try encodeTagged(p, op: op, to: encoder)
        case .termDetach(let p): try encodeTagged(p, op: op, to: encoder)
        case .auth(let p): try encodeTagged(p, op: op, to: encoder)
        case .ping(let p): try encodeTagged(p, op: op, to: encoder)
        case .unknown(let op, let fields): try encodeUnknown(fields, op: op, to: encoder)
        }
    }

    /// The text frame to send.
    public func jsonString() throws -> String {
        String(decoding: try NanodeJSON.encode(self), as: UTF8.self)
    }
}

/// Whether the app is on screen.
public struct PresenceState: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let foreground: Self = "foreground"
    /// A socket is `background` until its first `presence`.
    public static let background: Self = "background"

    public static let known: [Self] = [.foreground, .background]
}

/// `presence`.
public struct Presence: Codable, Hashable, Sendable {
    public var state: PresenceState
    /// The thread on screen, when `foreground`.
    public var threadID: UUIDString?

    public init(state: PresenceState, threadID: UUIDString? = nil) {
        self.state = state
        self.threadID = threadID
    }

    enum CodingKeys: String, CodingKey {
        case state
        case threadID = "thread_id"
    }
}

/// `subscribe`.
public struct Subscribe: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    /// The last `seq` the client applied; absent to start from the latest.
    public var afterSeq: Int64?

    public init(threadID: UUIDString, afterSeq: Int64? = nil) {
        self.threadID = threadID
        self.afterSeq = afterSeq
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case afterSeq = "after_seq"
    }
}

/// An op that names only a thread: `unsubscribe`, `abort`.
public struct ThreadRef: Codable, Hashable, Sendable {
    public var threadID: UUIDString

    public init(threadID: UUIDString) { self.threadID = threadID }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
    }
}

/// `send`.
public struct SendMessage: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    /// The idempotency key: a fresh lower-cased UUID, kept until acknowledged.
    public var clientMsgID: String
    public var text: String
    /// Default `queue` when absent.
    public var mode: MessageMode?

    public init(threadID: UUIDString, clientMsgID: String, text: String, mode: MessageMode? = nil) {
        self.threadID = threadID
        self.clientMsgID = clientMsgID
        self.text = text
        self.mode = mode
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case clientMsgID = "client_msg_id"
        case text, mode
    }
}

/// `approve`.
public struct Approve: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    public var approvalID: UUIDString
    /// `approved` or `denied`.
    public var decision: ApprovalDecision

    public init(threadID: UUIDString, approvalID: UUIDString, decision: ApprovalDecision) {
        self.threadID = threadID
        self.approvalID = approvalID
        self.decision = decision
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case approvalID = "approval_id"
        case decision
    }
}

/// `term.open`.
public struct TermOpen: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    /// Attach to this terminal (`agent` for the agent's); absent to create a
    /// new user terminal.
    public var terminalID: String?
    /// 2 to 500.
    public var cols: Int
    /// 1 to 200.
    public var rows: Int
    /// Echoed in `term.attached` or `error`.
    public var reqID: String
    /// Leave a sleeping thread asleep: refused with `thread_not_active`
    /// unless it is active or already waking. Sent only when true.
    public var noWake: Bool

    public init(
        threadID: UUIDString, terminalID: String? = nil, cols: Int, rows: Int, reqID: String, noWake: Bool = false
    ) {
        self.threadID = threadID
        self.terminalID = terminalID
        self.cols = cols
        self.rows = rows
        self.reqID = reqID
        self.noWake = noWake
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case terminalID = "terminal_id"
        case cols, rows
        case reqID = "req_id"
        case noWake = "no_wake"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        threadID = try c.decode(UUIDString.self, forKey: .threadID)
        terminalID = try c.decodeIfPresent(String.self, forKey: .terminalID)
        cols = try c.decode(Int.self, forKey: .cols)
        rows = try c.decode(Int.self, forKey: .rows)
        reqID = try c.decode(String.self, forKey: .reqID)
        noWake = try c.decodeIfPresent(Bool.self, forKey: .noWake) ?? false
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(threadID, forKey: .threadID)
        try c.encodeIfPresent(terminalID, forKey: .terminalID)
        try c.encode(cols, forKey: .cols)
        try c.encode(rows, forKey: .rows)
        try c.encode(reqID, forKey: .reqID)
        if noWake { try c.encode(true, forKey: .noWake) }
    }
}

/// `term.resize`.
public struct TermResize: Codable, Hashable, Sendable {
    public var channel: UInt16
    public var cols: Int
    public var rows: Int

    public init(channel: UInt16, cols: Int, rows: Int) {
        self.channel = channel
        self.cols = cols
        self.rows = rows
    }
}

/// `term.detach`.
public struct TermDetach: Codable, Hashable, Sendable {
    public var channel: UInt16

    public init(channel: UInt16) { self.channel = channel }
}

/// `auth`.
public struct Auth: Codable, Hashable, Sendable {
    /// A fresh access token for the same user.
    public var token: Secret

    public init(token: Secret) { self.token = token }
}

/// `ping` and `pong`. `t` is any JSON value, echoed exactly.
public struct Ping: Codable, Hashable, Sendable {
    public var t: JSONValue?

    public init(t: JSONValue? = nil) { self.t = t }
}
