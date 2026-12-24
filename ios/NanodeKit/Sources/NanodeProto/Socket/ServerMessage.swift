import Foundation

// The client WebSocket (client-protocol.md, WebSocket; nanode-proto's
// client/ws.rs): ops the client sends and messages the server sends, both
// JSON objects tagged by `op`.

// MARK: - Client to server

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

// MARK: - Server to client

/// A text frame from the server to the client.
///
/// ```swift
/// let message = try ServerMessage(jsonString: text)
/// ```
public enum ServerMessage: Codable, Hashable, Sendable {
    /// The first message on a socket.
    case ready(Ready)
    /// The thread as it is when a subscription opens.
    case baseline(Baseline)
    /// A durable event (`{op: "event", event: {...}}`).
    case event(Event)
    /// Replay is done; the snapshot of open items.
    case caughtUp(CaughtUp)
    /// Too many events missed; page through the API.
    case resync(Resync)
    /// Streamed text.
    case delta(Delta)
    /// A thread changed, or is gone.
    case threadPatch(ThreadPatch)
    /// A `send` was stored.
    case ack(Ack)
    /// An `auth` was accepted.
    case authOK(AuthOK)
    /// A `term.open` attached.
    case termAttached(TermAttached)
    /// A terminal channel closed.
    case termClosed(TermClosed)
    /// An op failed.
    case error(ServerError)
    /// The answer to `ping`.
    case pong(Ping)
    /// An op this build does not know, with its fields (without `op`) as read.
    case unknown(op: String, fields: [String: JSONValue])

    /// Every op this build knows, in the order ws.rs lists them.
    public static let knownOps = [
        "ready", "baseline", "event", "caught_up", "resync", "delta", "thread.patch", "ack", "auth.ok",
        "term.attached", "term.closed", "error", "pong",
    ]

    public var op: String {
        switch self {
        case .ready: "ready"
        case .baseline: "baseline"
        case .event: "event"
        case .caughtUp: "caught_up"
        case .resync: "resync"
        case .delta: "delta"
        case .threadPatch: "thread.patch"
        case .ack: "ack"
        case .authOK: "auth.ok"
        case .termAttached: "term.attached"
        case .termClosed: "term.closed"
        case .error: "error"
        case .pong: "pong"
        case .unknown(let op, _): op
        }
    }

    /// Read a text frame. A known op whose fields do not match is an error;
    /// an unknown op is not.
    public init(jsonString: String) throws {
        self = try NanodeJSON.decode(ServerMessage.self, from: Data(jsonString.utf8))
    }

    /// Read a text frame from its bytes.
    public init(jsonData: Data) throws {
        self = try NanodeJSON.decode(ServerMessage.self, from: jsonData)
    }

    /// The thread the message is about, when it names one.
    public var threadID: UUIDString? {
        switch self {
        case .baseline(let m): m.threadID
        case .event(let e): e.threadID
        case .caughtUp(let m): m.threadID
        case .resync(let m): m.threadID
        case .delta(let d): d.threadID
        case .threadPatch(let p): p.threadID
        case .ack(let m): m.threadID
        case .termAttached(let m): m.threadID
        default: nil
        }
    }

    public init(from decoder: any Decoder) throws {
        let op = try decodeOp(decoder)
        switch op {
        case "ready": self = .ready(try Ready(from: decoder))
        case "baseline": self = .baseline(try Baseline(from: decoder))
        case "event": self = .event(try EventEnvelope(from: decoder).event)
        case "caught_up": self = .caughtUp(try CaughtUp(from: decoder))
        case "resync": self = .resync(try Resync(from: decoder))
        case "delta": self = .delta(try Delta(from: decoder))
        case "thread.patch": self = .threadPatch(try ThreadPatch(from: decoder))
        case "ack": self = .ack(try Ack(from: decoder))
        case "auth.ok": self = .authOK(try AuthOK(from: decoder))
        case "term.attached": self = .termAttached(try TermAttached(from: decoder))
        case "term.closed": self = .termClosed(try TermClosed(from: decoder))
        case "error": self = .error(try ServerError(from: decoder))
        case "pong": self = .pong(try Ping(from: decoder))
        default: self = .unknown(op: op, fields: try unknownFields(decoder))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        switch self {
        case .ready(let p): try encodeTagged(p, op: op, to: encoder)
        case .baseline(let p): try encodeTagged(p, op: op, to: encoder)
        case .event(let e): try encodeTagged(EventEnvelope(event: e), op: op, to: encoder)
        case .caughtUp(let p): try encodeTagged(p, op: op, to: encoder)
        case .resync(let p): try encodeTagged(p, op: op, to: encoder)
        case .delta(let p): try encodeTagged(p, op: op, to: encoder)
        case .threadPatch(let p): try encodeTagged(p, op: op, to: encoder)
        case .ack(let p): try encodeTagged(p, op: op, to: encoder)
        case .authOK(let p): try encodeTagged(p, op: op, to: encoder)
        case .termAttached(let p): try encodeTagged(p, op: op, to: encoder)
        case .termClosed(let p): try encodeTagged(p, op: op, to: encoder)
        case .error(let p): try encodeTagged(p, op: op, to: encoder)
        case .pong(let p): try encodeTagged(p, op: op, to: encoder)
        case .unknown(let op, let fields): try encodeUnknown(fields, op: op, to: encoder)
        }
    }
}

struct EventEnvelope: Codable {
    var event: Event
}

/// `ready`.
public struct Ready: Codable, Hashable, Sendable {
    /// The protocol version the server speaks: 1.
    public var protocolVersion: Int
    public var userID: UUIDString
    /// The device named in the upgrade.
    public var deviceID: UUIDString
    public var serverTime: Timestamp

    public init(protocolVersion: Int = NanodeProto.protocolVersion, userID: UUIDString, deviceID: UUIDString,
        serverTime: Timestamp)
    {
        self.protocolVersion = protocolVersion
        self.userID = userID
        self.deviceID = deviceID
        self.serverTime = serverTime
    }

    enum CodingKeys: String, CodingKey {
        case protocolVersion = "protocol"
        case userID = "user_id"
        case deviceID = "device_id"
        case serverTime = "server_time"
    }
}

/// `baseline`.
public struct Baseline: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    /// As it is now.
    public var thread: NanodeThread

    public init(threadID: UUIDString, thread: NanodeThread) {
        self.threadID = threadID
        self.thread = thread
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case thread
    }
}

/// `caught_up`: the snapshot taken at `seq`.
public struct CaughtUp: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    /// The last event sent.
    public var seq: Int64
    /// One per started, uncompleted item.
    public var openItems: [OpenItem]
    /// The open terminals.
    public var terminals: [TerminalInfo]
    /// The background tasks as the machine last reported them, with the
    /// `task.*` events up to `seq` applied: the running ones and the ended
    /// ones it still remembers. Absent reads as empty; omitted when empty.
    public var tasks: [TaskInfo]
    public var desktop: DesktopInfo

    public init(
        threadID: UUIDString, seq: Int64, openItems: [OpenItem] = [], terminals: [TerminalInfo] = [],
        tasks: [TaskInfo] = [], desktop: DesktopInfo = DesktopInfo(running: false, control: .agent)
    ) {
        self.threadID = threadID
        self.seq = seq
        self.openItems = openItems
        self.terminals = terminals
        self.tasks = tasks
        self.desktop = desktop
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case seq
        case openItems = "open_items"
        case terminals, tasks, desktop
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        threadID = try c.decode(UUIDString.self, forKey: .threadID)
        seq = try c.decode(Int64.self, forKey: .seq)
        openItems = try c.decode([OpenItem].self, forKey: .openItems)
        terminals = try c.decode([TerminalInfo].self, forKey: .terminals)
        tasks = try c.decodeIfPresent([TaskInfo].self, forKey: .tasks) ?? []
        desktop = try c.decode(DesktopInfo.self, forKey: .desktop)
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(threadID, forKey: .threadID)
        try c.encode(seq, forKey: .seq)
        try c.encode(openItems, forKey: .openItems)
        try c.encode(terminals, forKey: .terminals)
        if !tasks.isEmpty { try c.encode(tasks, forKey: .tasks) }
        try c.encode(desktop, forKey: .desktop)
    }
}

/// `resync`: the server dropped the subscription instead of replaying.
public struct Resync: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    /// The thread's newest `seq`.
    public var lastSeq: Int64

    public init(threadID: UUIDString, lastSeq: Int64) {
        self.threadID = threadID
        self.lastSeq = lastSeq
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case lastSeq = "last_seq"
    }
}

/// `thread.patch`: the whole thread, or a deleted thread's tombstone.
public enum ThreadPatch: Codable, Hashable, Sendable {
    /// The whole thread; apply only if its `rev` is higher than the one held.
    case full(NanodeThread)
    /// The thread's rows are gone (sent once): remove it and its cache.
    case deleted(threadID: UUIDString, rev: Int64)

    public var threadID: UUIDString {
        switch self {
        case .full(let t): t.id
        case .deleted(let id, _): id
        }
    }

    public var rev: Int64 {
        switch self {
        case .full(let t): t.rev
        case .deleted(_, let rev): rev
        }
    }

    enum CodingKeys: String, CodingKey {
        case thread
        case threadID = "thread_id"
        case rev, deleted
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        if let thread = try c.decodeIfPresent(NanodeThread.self, forKey: .thread) {
            self = .full(thread)
        } else {
            _ = try c.decode(Bool.self, forKey: .deleted)
            self = .deleted(
                threadID: try c.decode(UUIDString.self, forKey: .threadID), rev: try c.decode(Int64.self, forKey: .rev))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .full(let t):
            try c.encode(t, forKey: .thread)
        case .deleted(let id, let rev):
            try c.encode(id, forKey: .threadID)
            try c.encode(rev, forKey: .rev)
            try c.encode(true, forKey: .deleted)
        }
    }
}

/// `ack`.
public struct Ack: Codable, Hashable, Sendable {
    public var clientMsgID: String
    public var threadID: UUIDString
    /// The `seq` of its `message.user` event.
    public var seq: Int64

    public init(clientMsgID: String, threadID: UUIDString, seq: Int64) {
        self.clientMsgID = clientMsgID
        self.threadID = threadID
        self.seq = seq
    }

    enum CodingKeys: String, CodingKey {
        case clientMsgID = "client_msg_id"
        case threadID = "thread_id"
        case seq
    }
}

/// `auth.ok`.
public struct AuthOK: Codable, Hashable, Sendable {
    public var userID: UUIDString
    /// When the new token expires.
    public var expiresAt: Timestamp

    public init(userID: UUIDString, expiresAt: Timestamp) {
        self.userID = userID
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case userID = "user_id"
        case expiresAt = "expires_at"
    }
}

/// `term.attached`. Sent before any output frame for its channel.
public struct TermAttached: Codable, Hashable, Sendable {
    /// From `term.open`.
    public var reqID: String
    public var threadID: UUIDString
    public var terminalID: String
    /// The channel for binary frames; from 1, never reused on a socket.
    public var channel: UInt16
    public var cols: Int
    public var rows: Int

    public init(reqID: String, threadID: UUIDString, terminalID: String, channel: UInt16, cols: Int, rows: Int) {
        self.reqID = reqID
        self.threadID = threadID
        self.terminalID = terminalID
        self.channel = channel
        self.cols = cols
        self.rows = rows
    }

    enum CodingKeys: String, CodingKey {
        case reqID = "req_id"
        case threadID = "thread_id"
        case terminalID = "terminal_id"
        case channel, cols, rows
    }
}

/// `term.closed`. With `exitCode` the terminal is gone; without it only the
/// attach ended.
public struct TermClosed: Codable, Hashable, Sendable {
    public var channel: UInt16
    public var exitCode: Int?

    public init(channel: UInt16, exitCode: Int? = nil) {
        self.channel = channel
        self.exitCode = exitCode
    }

    enum CodingKeys: String, CodingKey {
        case channel
        case exitCode = "exit_code"
    }
}

/// `error`.
public struct ServerError: Codable, Hashable, Sendable {
    public var code: ErrorCode
    /// For people.
    public var message: String
    /// The `client_msg_id`, `req_id`, `approval_id` or `thread_id` of the op
    /// it answers.
    public var ref: String?

    public init(code: ErrorCode, message: String, ref: String? = nil) {
        self.code = code
        self.message = message
        self.ref = ref
    }
}

// MARK: - Tag coding

private struct OpKey: CodingKey {
    var stringValue: String { "op" }
    var intValue: Int? { nil }
    init() {}
    init?(stringValue: String) { guard stringValue == "op" else { return nil } }
    init?(intValue: Int) { nil }
}

private func decodeOp(_ decoder: any Decoder) throws -> String {
    try decoder.container(keyedBy: OpKey.self).decode(String.self, forKey: OpKey())
}

private func unknownFields(_ decoder: any Decoder) throws -> [String: JSONValue] {
    var fields = try decoder.singleValueContainer().decode([String: JSONValue].self)
    fields.removeValue(forKey: "op")
    return fields
}

private func encodeTagged(_ payload: some Encodable, op: String, to encoder: any Encoder) throws {
    var fields = try JSONValue(encoding: payload).objectValue ?? [:]
    fields["op"] = .string(op)
    var c = encoder.singleValueContainer()
    try c.encode(fields)
}

private func encodeUnknown(_ fields: [String: JSONValue], op: String, to encoder: any Encoder) throws {
    var all = fields
    all["op"] = .string(op)
    var c = encoder.singleValueContainer()
    try c.encode(all)
}
