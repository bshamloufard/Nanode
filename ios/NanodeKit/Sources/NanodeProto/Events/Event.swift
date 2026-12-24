// The event schema (docs/contracts/events.md; nanode-proto's events.rs):
// the durable event envelope, its typed view, items, ephemeral deltas and
// the snapshot of open items.

// MARK: - Envelope

/// A durable event as it is stored and forwarded (events.md, Envelope).
///
/// `data` is kept verbatim as JSON, so an event of a type this build does
/// not know, or whose data this build cannot read, is still stored and
/// applied (it advances the log). ``body`` is the typed view, read once with
/// the event: the log, the timeline and the screen all use it. Two events are
/// equal when what was received is.
public struct Event: Codable, Hashable, Sendable {
    /// The thread the event belongs to.
    public var threadID: UUIDString
    /// Position in the thread's log, from 1, with no gaps.
    public var seq: Int64
    /// When the event happened at its origin. Not used for ordering.
    public var ts: Timestamp
    /// Dotted type name, such as `item.completed`.
    public var type: String { didSet { body = .read(type: type, data: data, from: data) } }
    /// The agent turn the event belongs to.
    public var turnID: UUIDString?
    /// Type-specific object, as received. Always present; `null` or absent
    /// reads as `{}`.
    public var data: JSONValue { didSet { body = .read(type: type, data: data, from: data) } }
    /// The typed view of `type` and `data`. An unknown type is
    /// ``EventBody/unknown(type:data:)``; a known type whose data cannot be
    /// read is ``EventBody/invalid(type:data:reason:)``.
    public private(set) var body: EventBody

    public init(
        threadID: UUIDString, seq: Int64, ts: Timestamp, type: String, turnID: UUIDString? = nil,
        data: JSONValue = .emptyObject
    ) {
        self.threadID = threadID
        self.seq = seq
        self.ts = ts
        self.type = type
        self.turnID = turnID
        self.data = data.isNull ? .emptyObject : data
        body = .read(type: type, data: self.data, from: self.data)
    }

    /// An event built from its typed body.
    public init(threadID: UUIDString, seq: Int64, ts: Timestamp, turnID: UUIDString? = nil, body: EventBody) throws {
        let (type, data) = try body.parts()
        self.init(threadID: threadID, seq: seq, ts: ts, type: type, turnID: turnID, data: data)
    }

    /// The typed view; throws when a known type's data cannot be read.
    public func parse() throws -> EventBody {
        try EventBody.parse(type: type, data: data)
    }

    /// Whether this is one of the two input types (`message.user`, `trigger.received`).
    public var isInput: Bool { EventBody.isInputType(type) }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case seq, ts, type
        case turnID = "turn_id"
        case data
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        threadID = try c.decode(UUIDString.self, forKey: .threadID)
        seq = try c.decode(Int64.self, forKey: .seq)
        ts = try c.decode(Timestamp.self, forKey: .ts)
        type = try c.decode(String.self, forKey: .type)
        turnID = try c.decodeIfPresent(UUIDString.self, forKey: .turnID)
        if let received = try c.decodeIfPresent(JSONValue.self, forKey: .data) {
            data = received
            body = .read(type: type, data: data, from: ReceivedEventData(event: c))
        } else {
            data = .emptyObject
            body = .read(type: type, data: data, from: data)
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(threadID, forKey: .threadID)
        try c.encode(seq, forKey: .seq)
        try c.encode(ts, forKey: .ts)
        try c.encode(type, forKey: .type)
        try c.encodeIfPresent(turnID, forKey: .turnID)
        try c.encode(data, forKey: .data)
    }

    public static func == (a: Event, b: Event) -> Bool {
        a.seq == b.seq && a.threadID == b.threadID && a.ts == b.ts && a.type == b.type && a.turnID == b.turnID
            && a.data == b.data
    }

    public func hash(into hasher: inout Hasher) {
        hasher.combine(threadID)
        hasher.combine(seq)
        hasher.combine(ts)
        hasher.combine(type)
        hasher.combine(turnID)
        hasher.combine(data)
    }
}

/// What an event's typed body is read from.
protocol EventDataSource {
    func decode<T: Decodable>(as type: T.Type) throws -> T
}

extension EventDataSource {
    func decode<T: Decodable>() throws -> T { try decode(as: T.self) }
}

/// The data as a value.
extension JSONValue: EventDataSource {}

/// The data in the JSON being decoded: read from there, it is not written
/// out and parsed a second time.
private struct ReceivedEventData: EventDataSource {
    let event: KeyedDecodingContainer<Event.CodingKeys>

    func decode<T: Decodable>(as type: T.Type) throws -> T { try event.decode(type, forKey: .data) }
}

// MARK: - Typed view

/// The typed view of an event's `type` and `data`, one case per type in
/// events.md.
public enum EventBody: Hashable, Sendable {
    /// A user message was accepted. An input.
    case messageUser(MessageUser)
    /// A webhook, schedule or recovery woke the thread. An input.
    case triggerReceived(TriggerReceived)
    case turnStarted(TurnStarted)
    case inputConsumed(InputConsumed)
    case inputCancelled(InputCancelled)
    case turnCompleted(TurnCompleted)
    /// The item as known at the start (`data.item`).
    case itemStarted(Item)
    /// The item in its final form (`data.item`).
    case itemCompleted(Item)
    case contextCompacted(ContextCompacted)
    case approvalRequested(ApprovalRequested)
    case gitPushed(GitPushed)
    case approvalResolved(ApprovalResolved)
    case artifactCreated(ArtifactCreated)
    case notice(Notice)
    case threadCreated(ThreadCreated)
    case threadState(ThreadStateChanged)
    case capsuleWritten(CapsuleWritten)
    case threadRestored(ThreadRestored)
    case terminalOpened(TerminalInfo)
    case terminalClosed(TerminalClosed)
    case desktopState(DesktopState)
    /// A background task started.
    case taskStarted(TaskStarted)
    /// A background task ended. A second one for the same task is ignored
    /// (events.md).
    case taskEnded(TaskEnded)
    /// The agent started another thread from this one.
    case threadSpawned(ThreadSpawned)
    /// A type this build does not know, with its data as read. Store it and
    /// render nothing.
    case unknown(type: String, data: JSONValue)
    /// A known type whose data could not be read (only from ``Event/body``).
    case invalid(type: String, data: JSONValue, reason: String)

    /// Every type this build knows, in the order events.rs lists them.
    public static let knownTypes: [String] = [
        "message.user", "trigger.received", "turn.started", "input.consumed", "input.cancelled",
        "turn.completed", "item.started", "item.completed", "context.compacted", "approval.requested",
        "git.pushed", "approval.resolved", "artifact.created", "notice", "thread.created", "thread.state",
        "capsule.written", "thread.restored", "terminal.opened", "terminal.closed", "desktop.state",
        "task.started", "task.ended", "thread.spawned",
    ]

    /// Whether an event type is an input (events.md, Conversation).
    public static func isInputType(_ type: String) -> Bool {
        type == "message.user" || type == "trigger.received"
    }

    /// The event's `type`.
    public var type: String {
        switch self {
        case .messageUser: "message.user"
        case .triggerReceived: "trigger.received"
        case .turnStarted: "turn.started"
        case .inputConsumed: "input.consumed"
        case .inputCancelled: "input.cancelled"
        case .turnCompleted: "turn.completed"
        case .itemStarted: "item.started"
        case .itemCompleted: "item.completed"
        case .contextCompacted: "context.compacted"
        case .approvalRequested: "approval.requested"
        case .gitPushed: "git.pushed"
        case .approvalResolved: "approval.resolved"
        case .artifactCreated: "artifact.created"
        case .notice: "notice"
        case .threadCreated: "thread.created"
        case .threadState: "thread.state"
        case .capsuleWritten: "capsule.written"
        case .threadRestored: "thread.restored"
        case .terminalOpened: "terminal.opened"
        case .terminalClosed: "terminal.closed"
        case .desktopState: "desktop.state"
        case .taskStarted: "task.started"
        case .taskEnded: "task.ended"
        case .threadSpawned: "thread.spawned"
        case .unknown(let type, _), .invalid(let type, _, _): type
        }
    }

    /// Build the typed value from a type and its data. A known type whose
    /// data does not match is an error; an unknown type is not.
    public static func parse(type: String, data: JSONValue) throws -> EventBody {
        try parse(type: type, data: data, from: data.isNull ? .emptyObject : data)
    }

    /// The same, never failing: data that does not match is
    /// ``invalid(type:data:reason:)``.
    static func read(type: String, data: JSONValue, from source: some EventDataSource) -> EventBody {
        do {
            return try parse(type: type, data: data, from: source)
        } catch {
            return .invalid(type: type, data: data, reason: String(describing: error))
        }
    }

    private static func parse(type: String, data: JSONValue, from source: some EventDataSource) throws -> EventBody {
        switch type {
        case "message.user": return .messageUser(try source.decode())
        case "trigger.received": return .triggerReceived(try source.decode())
        case "turn.started": return .turnStarted(try source.decode())
        case "input.consumed": return .inputConsumed(try source.decode())
        case "input.cancelled": return .inputCancelled(try source.decode())
        case "turn.completed": return .turnCompleted(try source.decode())
        case "item.started": return .itemStarted(try source.decode(as: ItemEnvelope.self).item)
        case "item.completed": return .itemCompleted(try source.decode(as: ItemEnvelope.self).item)
        case "context.compacted": return .contextCompacted(try source.decode())
        case "approval.requested": return .approvalRequested(try source.decode())
        case "git.pushed": return .gitPushed(try source.decode())
        case "approval.resolved": return .approvalResolved(try source.decode())
        case "artifact.created": return .artifactCreated(try source.decode())
        case "notice": return .notice(try source.decode())
        case "thread.created": return .threadCreated(try source.decode())
        case "thread.state": return .threadState(try source.decode())
        case "capsule.written": return .capsuleWritten(try source.decode())
        case "thread.restored": return .threadRestored(try source.decode())
        case "terminal.opened": return .terminalOpened(try source.decode())
        case "terminal.closed": return .terminalClosed(try source.decode())
        case "desktop.state": return .desktopState(try source.decode())
        case "task.started": return .taskStarted(try source.decode())
        case "task.ended": return .taskEnded(try source.decode())
        case "thread.spawned": return .threadSpawned(try source.decode())
        default: return .unknown(type: type, data: data)
        }
    }

    /// The type and data, for writing.
    public func parts() throws -> (type: String, data: JSONValue) {
        let data: JSONValue
        switch self {
        case .messageUser(let v): data = try JSONValue(encoding: v)
        case .triggerReceived(let v): data = try JSONValue(encoding: v)
        case .turnStarted(let v): data = try JSONValue(encoding: v)
        case .inputConsumed(let v): data = try JSONValue(encoding: v)
        case .inputCancelled(let v): data = try JSONValue(encoding: v)
        case .turnCompleted(let v): data = try JSONValue(encoding: v)
        case .itemStarted(let v), .itemCompleted(let v): data = try JSONValue(encoding: ItemEnvelope(item: v))
        case .contextCompacted(let v): data = try JSONValue(encoding: v)
        case .approvalRequested(let v): data = try JSONValue(encoding: v)
        case .gitPushed(let v): data = try JSONValue(encoding: v)
        case .approvalResolved(let v): data = try JSONValue(encoding: v)
        case .artifactCreated(let v): data = try JSONValue(encoding: v)
        case .notice(let v): data = try JSONValue(encoding: v)
        case .threadCreated(let v): data = try JSONValue(encoding: v)
        case .threadState(let v): data = try JSONValue(encoding: v)
        case .capsuleWritten(let v): data = try JSONValue(encoding: v)
        case .threadRestored(let v): data = try JSONValue(encoding: v)
        case .terminalOpened(let v): data = try JSONValue(encoding: v)
        case .terminalClosed(let v): data = try JSONValue(encoding: v)
        case .desktopState(let v): data = try JSONValue(encoding: v)
        case .taskStarted(let v): data = try JSONValue(encoding: v)
        case .taskEnded(let v): data = try JSONValue(encoding: v)
        case .threadSpawned(let v): data = try JSONValue(encoding: v)
        case .unknown(_, let raw), .invalid(_, let raw, _): data = raw
        }
        return (type, data)
    }
}

struct ItemEnvelope: Codable {
    var item: Item
}

// MARK: - Enumerated fields of events

/// What woke a thread with `trigger.received`.
public struct TriggerSource: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let githubCI: Self = "github_ci"
    public static let schedule: Self = "schedule"
    public static let webhook: Self = "webhook"
    /// An interrupted turn.
    public static let recovery: Self = "recovery"
    /// Another thread's agent started this thread; `ref` carries
    /// `parent_thread_id`.
    public static let thread: Self = "thread"

    public static let known: [Self] = [.githubCI, .schedule, .webhook, .recovery, .thread]
}

/// What started a turn (`turn.started.trigger`).
public struct TurnTrigger: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let user: Self = "user"
    public static let trigger: Self = "trigger"

    public static let known: [Self] = [.user, .trigger]
}

/// The level of a `notice`.
public struct NoticeLevel: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let info: Self = "info"
    public static let warning: Self = "warning"
    public static let error: Self = "error"

    public static let known: [Self] = [.info, .warning, .error]
}

/// The channel a tool acts through.
public struct ToolChannel: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let shell: Self = "shell"
    public static let files: Self = "files"
    public static let browser: Self = "browser"
    public static let pixels: Self = "pixels"
    public static let accessibility: Self = "accessibility"
    public static let nanode: Self = "nanode"
    /// A subagent the call started (`run_subagent`): its `output` is the
    /// subagent's final message.
    public static let agent: Self = "agent"
    public static let other: Self = "other"

    public static let known: [Self] = [.shell, .files, .browser, .pixels, .accessibility, .nanode, .agent, .other]
}

/// The status of a tool call.
public struct ToolStatus: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let running: Self = "running"
    public static let ok: Self = "ok"
    public static let error: Self = "error"

    public static let known: [Self] = [.running, .ok, .error]
}

// MARK: - Event data

/// `message.user`.
public struct MessageUser: Codable, Hashable, Sendable {
    public var clientMsgID: String
    public var text: String
    /// Always written; absent reads as `queue`.
    public var mode: MessageMode

    public init(clientMsgID: String, text: String, mode: MessageMode = .queue) {
        self.clientMsgID = clientMsgID
        self.text = text
        self.mode = mode
    }

    enum CodingKeys: String, CodingKey {
        case clientMsgID = "client_msg_id"
        case text, mode
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        clientMsgID = try c.decode(String.self, forKey: .clientMsgID)
        text = try c.decode(String.self, forKey: .text)
        mode = try c.decodeIfPresent(MessageMode.self, forKey: .mode) ?? .queue
    }
}

/// `trigger.received`.
public struct TriggerReceived: Codable, Hashable, Sendable {
    /// An opaque string.
    public var triggerID: String
    public var source: TriggerSource
    /// The prompt the agent will see.
    public var text: String
    /// One line for the UI.
    public var summary: String
    /// Free-form: repository, branch, run URL. Possibly empty.
    public var ref: [String: JSONValue]

    public init(
        triggerID: String, source: TriggerSource, text: String, summary: String, ref: [String: JSONValue] = [:]
    ) {
        self.triggerID = triggerID
        self.source = source
        self.text = text
        self.summary = summary
        self.ref = ref
    }

    enum CodingKeys: String, CodingKey {
        case triggerID = "trigger_id"
        case source, text, summary, ref
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        triggerID = try c.decode(String.self, forKey: .triggerID)
        source = try c.decode(TriggerSource.self, forKey: .source)
        text = try c.decode(String.self, forKey: .text)
        summary = try c.decode(String.self, forKey: .summary)
        ref = try c.decodeIfPresent([String: JSONValue].self, forKey: .ref) ?? [:]
    }
}

/// `turn.started`.
public struct TurnStarted: Codable, Hashable, Sendable {
    public var trigger: TurnTrigger
    /// The inputs that started the turn.
    public var inputSeqs: [Int64]

    public init(trigger: TurnTrigger, inputSeqs: [Int64]) {
        self.trigger = trigger
        self.inputSeqs = inputSeqs
    }

    enum CodingKeys: String, CodingKey {
        case trigger
        case inputSeqs = "input_seqs"
    }
}

/// `input.consumed`.
public struct InputConsumed: Codable, Hashable, Sendable {
    public var inputSeq: Int64

    public init(inputSeq: Int64) { self.inputSeq = inputSeq }

    enum CodingKeys: String, CodingKey {
        case inputSeq = "input_seq"
    }
}

/// `input.cancelled`. Never carries a `turn_id`.
public struct InputCancelled: Codable, Hashable, Sendable {
    public var inputSeqs: [Int64]
    public var reason: CancelReason

    public init(inputSeqs: [Int64], reason: CancelReason) {
        self.inputSeqs = inputSeqs
        self.reason = reason
    }

    enum CodingKeys: String, CodingKey {
        case inputSeqs = "input_seqs"
        case reason
    }
}

/// `turn.completed`.
public struct TurnCompleted: Codable, Hashable, Sendable {
    public var status: TurnStatus
    /// Why it failed.
    public var error: ErrorInfo?
    /// The cause of an abort, when known.
    public var abortedBy: AbortReason?
    /// Authoritative usage; always present in a stored event.
    public var usage: TurnUsage?
    /// What the harness counted; absent when the control plane closed the turn.
    public var harnessUsage: HarnessUsage?
    public var durationMs: Int64

    public init(
        status: TurnStatus, error: ErrorInfo? = nil, abortedBy: AbortReason? = nil, usage: TurnUsage? = nil,
        harnessUsage: HarnessUsage? = nil, durationMs: Int64
    ) {
        self.status = status
        self.error = error
        self.abortedBy = abortedBy
        self.usage = usage
        self.harnessUsage = harnessUsage
        self.durationMs = durationMs
    }

    enum CodingKeys: String, CodingKey {
        case status, error
        case abortedBy = "aborted_by"
        case usage
        case harnessUsage = "harness_usage"
        case durationMs = "duration_ms"
    }
}

/// `context.compacted`.
public struct ContextCompacted: Codable, Hashable, Sendable {
    public var tokensBefore: Int64
    public var tokensAfter: Int64
    public var summaryChars: Int64

    public init(tokensBefore: Int64, tokensAfter: Int64, summaryChars: Int64) {
        self.tokensBefore = tokensBefore
        self.tokensAfter = tokensAfter
        self.summaryChars = summaryChars
    }

    enum CodingKeys: String, CodingKey {
        case tokensBefore = "tokens_before"
        case tokensAfter = "tokens_after"
        case summaryChars = "summary_chars"
    }
}

/// `approval.requested`. Only a `push_default_branch` approval is enforced
/// by the control plane; every other kind and every `summary` is the
/// agent's own text.
public struct ApprovalRequested: Codable, Hashable, Sendable {
    public var approvalID: UUIDString
    public var kind: ApprovalKind
    /// One line for the UI.
    public var summary: String
    /// Kind-specific; see ``PushDefaultBranchDetails``.
    public var details: [String: JSONValue]
    /// The tool call that asked.
    public var itemID: String?
    /// When it times out.
    public var expiresAt: Timestamp?

    public init(
        approvalID: UUIDString, kind: ApprovalKind, summary: String, details: [String: JSONValue] = [:],
        itemID: String? = nil, expiresAt: Timestamp? = nil
    ) {
        self.approvalID = approvalID
        self.kind = kind
        self.summary = summary
        self.details = details
        self.itemID = itemID
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case approvalID = "approval_id"
        case kind, summary, details
        case itemID = "item_id"
        case expiresAt = "expires_at"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        approvalID = try c.decode(UUIDString.self, forKey: .approvalID)
        kind = try c.decode(ApprovalKind.self, forKey: .kind)
        summary = try c.decode(String.self, forKey: .summary)
        details = try c.decodeIfPresent([String: JSONValue].self, forKey: .details) ?? [:]
        itemID = try c.decodeIfPresent(String.self, forKey: .itemID)
        expiresAt = try c.decodeIfPresent(Timestamp.self, forKey: .expiresAt)
    }

    /// `details` of a `push_default_branch` approval, when they read as such.
    public var pushDetails: PushDefaultBranchDetails? {
        try? PushDefaultBranchDetails(details: details)
    }
}

/// `details` of a `push_default_branch` approval.
public struct PushDefaultBranchDetails: Codable, Hashable, Sendable {
    /// `owner/name`.
    public var repo: String
    /// `refs/heads/<branch>`.
    public var ref: String
    /// The commit the branch is at now; forty zeros when it does not exist.
    public var oldSHA: String
    /// The commit the push will set it to.
    public var newSHA: String

    public init(repo: String, ref: String, oldSHA: String, newSHA: String) {
        self.repo = repo
        self.ref = ref
        self.oldSHA = oldSHA
        self.newSHA = newSHA
    }

    /// Read from an approval's `details`.
    public init(details: [String: JSONValue]) throws {
        self = try JSONValue.object(details).decode()
    }

    /// As an approval's `details`.
    public var details: [String: JSONValue] {
        ["repo": .string(repo), "ref": .string(ref), "old_sha": .string(oldSHA), "new_sha": .string(newSHA)]
    }

    enum CodingKeys: String, CodingKey {
        case repo, ref
        case oldSHA = "old_sha"
        case newSHA = "new_sha"
    }
}

/// `git.pushed`: one ref update GitHub accepted, as the control plane saw it.
public struct GitPushed: Codable, Hashable, Sendable {
    /// `owner/name`.
    public var repo: String
    /// `refs/heads/<branch>`.
    public var ref: String
    /// Forty zeros when the push created the ref.
    public var oldSHA: String
    /// Forty zeros when the push deleted the ref.
    public var newSHA: String
    /// The approval that let a default-branch push through.
    public var approvalID: UUIDString?

    public init(repo: String, ref: String, oldSHA: String, newSHA: String, approvalID: UUIDString? = nil) {
        self.repo = repo
        self.ref = ref
        self.oldSHA = oldSHA
        self.newSHA = newSHA
        self.approvalID = approvalID
    }

    enum CodingKeys: String, CodingKey {
        case repo, ref
        case oldSHA = "old_sha"
        case newSHA = "new_sha"
        case approvalID = "approval_id"
    }
}

/// `approval.resolved`.
public struct ApprovalResolved: Codable, Hashable, Sendable {
    public var approvalID: UUIDString
    public var decision: ApprovalDecision
    public var by: ResolvedBy

    public init(approvalID: UUIDString, decision: ApprovalDecision, by: ResolvedBy) {
        self.approvalID = approvalID
        self.decision = decision
        self.by = by
    }

    enum CodingKeys: String, CodingKey {
        case approvalID = "approval_id"
        case decision, by
    }
}

/// `artifact.created`.
public struct ArtifactCreated: Codable, Hashable, Sendable {
    public var artifactID: UUIDString
    public var kind: ArtifactKind
    public var title: String
    /// Its media type.
    public var mime: String?
    /// Its size.
    public var bytes: Int64?
    /// A video's length.
    public var durationMs: Int64?
    /// Where a thing that lives elsewhere is, such as a pull request.
    public var url: String?
    /// Whether the bytes are in Nanode's storage (fetched through the
    /// artifact URL route).
    public var stored: Bool
    /// When the stored bytes expire.
    public var expiresAt: Timestamp?

    public init(
        artifactID: UUIDString, kind: ArtifactKind, title: String, mime: String? = nil, bytes: Int64? = nil,
        durationMs: Int64? = nil, url: String? = nil, stored: Bool, expiresAt: Timestamp? = nil
    ) {
        self.artifactID = artifactID
        self.kind = kind
        self.title = title
        self.mime = mime
        self.bytes = bytes
        self.durationMs = durationMs
        self.url = url
        self.stored = stored
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case artifactID = "artifact_id"
        case kind, title, mime, bytes
        case durationMs = "duration_ms"
        case url, stored
        case expiresAt = "expires_at"
    }
}

/// `notice`.
public struct Notice: Codable, Hashable, Sendable {
    public var level: NoticeLevel
    /// Stable code from client-protocol.md, Codes.
    public var code: ErrorCode
    /// For people.
    public var message: String

    public init(level: NoticeLevel, code: ErrorCode, message: String) {
        self.level = level
        self.code = code
        self.message = message
    }
}

/// `thread.created`.
public struct ThreadCreated: Codable, Hashable, Sendable {
    public var title: String
    public var repo: RepoRef?
    public var model: String
    /// The thread whose agent started this one.
    public var parentThreadID: UUIDString?

    public init(title: String, repo: RepoRef? = nil, model: String, parentThreadID: UUIDString? = nil) {
        self.title = title
        self.repo = repo
        self.model = model
        self.parentThreadID = parentThreadID
    }

    enum CodingKeys: String, CodingKey {
        case title, repo, model
        case parentThreadID = "parent_thread_id"
    }
}

/// `thread.state`.
public struct ThreadStateChanged: Codable, Hashable, Sendable {
    public var state: ThreadState
    public var reason: ThreadStateReason
    /// More, for people.
    public var detail: String?

    public init(state: ThreadState, reason: ThreadStateReason, detail: String? = nil) {
        self.state = state
        self.reason = reason
        self.detail = detail
    }
}

/// `capsule.written`.
public struct CapsuleWritten: Codable, Hashable, Sendable {
    public var capsuleN: Int64
    public var atSeq: Int64
    public var bytes: Int64
    /// Bytes uploaded this time.
    public var newBytes: Int64

    public init(capsuleN: Int64, atSeq: Int64, bytes: Int64, newBytes: Int64) {
        self.capsuleN = capsuleN
        self.atSeq = atSeq
        self.bytes = bytes
        self.newBytes = newBytes
    }

    enum CodingKeys: String, CodingKey {
        case capsuleN = "capsule_n"
        case atSeq = "at_seq"
        case bytes
        case newBytes = "new_bytes"
    }
}

/// `thread.restored`.
public struct ThreadRestored: Codable, Hashable, Sendable {
    public var capsuleN: Int64
    public var atSeq: Int64

    public init(capsuleN: Int64, atSeq: Int64) {
        self.capsuleN = capsuleN
        self.atSeq = atSeq
    }

    enum CodingKeys: String, CodingKey {
        case capsuleN = "capsule_n"
        case atSeq = "at_seq"
    }
}

/// `terminal.closed`.
public struct TerminalClosed: Codable, Hashable, Sendable {
    public var terminalID: String
    public var exitCode: Int?

    public init(terminalID: String, exitCode: Int? = nil) {
        self.terminalID = terminalID
        self.exitCode = exitCode
    }

    enum CodingKeys: String, CodingKey {
        case terminalID = "terminal_id"
        case exitCode = "exit_code"
    }
}

/// `desktop.state`.
public struct DesktopState: Codable, Hashable, Sendable {
    public var running: Bool
    public var control: ControlHolder
    /// Why it changed; a free string.
    public var reason: String

    public init(running: Bool, control: ControlHolder, reason: String) {
        self.running = running
        self.control = control
        self.reason = reason
    }
}

// MARK: - Background tasks and started threads

/// How a background task ended (`task.ended.status`).
public struct TaskEndStatus: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// Its process exited by itself; `exit_code` says how.
    public static let exited: Self = "exited"
    /// The agent or the user stopped it; `stopped_by` says which.
    public static let stopped: Self = "stopped"
    /// It ran past its time limit and was stopped.
    public static let timedOut: Self = "timed_out"
    /// Its machine went away (the thread was restored on a new one): not a
    /// failure of the command.
    public static let lost: Self = "lost"

    public static let known: [Self] = [.exited, .stopped, .timedOut, .lost]

    /// The task's state after an end with this status. The two lists name
    /// the same values, so an unknown status is kept as an unknown state.
    public var taskState: TaskState { TaskState(rawValue: rawValue) }
}

/// Who stopped a background task (`task.ended.stopped_by`).
public struct TaskStoppedBy: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// The agent, with `task_stop`.
    public static let agent: Self = "agent"
    /// The user, through the client API.
    public static let user: Self = "user"

    public static let known: [Self] = [.agent, .user]
}

/// `task.started`. May carry no `turn_id`.
public struct TaskStarted: Codable, Hashable, Sendable {
    /// Opaque, unique in the thread.
    public var taskID: String
    /// What the UI shows.
    public var title: String
    /// The shell command it runs.
    public var command: String
    /// Whether the agent is told when it ends, and a run waits for it.
    public var notify: Bool
    /// The `task_start` tool call that started it.
    public var itemID: String?

    public init(taskID: String, title: String, command: String, notify: Bool, itemID: String? = nil) {
        self.taskID = taskID
        self.title = title
        self.command = command
        self.notify = notify
        self.itemID = itemID
    }

    enum CodingKeys: String, CodingKey {
        case taskID = "task_id"
        case title, command, notify
        case itemID = "item_id"
    }
}

/// `task.ended`. May carry no `turn_id`: a task can end long after the turn
/// that started it.
public struct TaskEnded: Codable, Hashable, Sendable {
    public var taskID: String
    public var status: TaskEndStatus
    /// Its process's exit code, when it exited.
    public var exitCode: Int?
    /// Who stopped it, with `stopped`.
    public var stoppedBy: TaskStoppedBy?
    /// How long it ran.
    public var durationMs: Int64

    public init(
        taskID: String, status: TaskEndStatus, exitCode: Int? = nil, stoppedBy: TaskStoppedBy? = nil, durationMs: Int64
    ) {
        self.taskID = taskID
        self.status = status
        self.exitCode = exitCode
        self.stoppedBy = stoppedBy
        self.durationMs = durationMs
    }

    enum CodingKeys: String, CodingKey {
        case taskID = "task_id"
        case status
        case exitCode = "exit_code"
        case stoppedBy = "stopped_by"
        case durationMs = "duration_ms"
    }
}

/// `thread.spawned`: the agent started another thread (`start_thread`).
/// Written by the control plane in the parent's log.
public struct ThreadSpawned: Codable, Hashable, Sendable {
    /// The new thread.
    public var threadID: UUIDString
    /// Its title.
    public var title: String
    /// The `start_thread` tool call that asked for it.
    public var itemID: String?

    public init(threadID: UUIDString, title: String, itemID: String? = nil) {
        self.threadID = threadID
        self.title = title
        self.itemID = itemID
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case title
        case itemID = "item_id"
    }
}

// MARK: - Items

/// One visible step of a turn (events.md, Items).
public struct Item: Codable, Hashable, Sendable {
    /// Unique within the thread; an opaque id.
    public var id: String
    /// One line for the UI. A reader that does not know the kind shows this.
    public var title: String
    /// `kind` and the fields that go with it.
    public var detail: ItemDetail

    public init(id: String, title: String, detail: ItemDetail) {
        self.id = id
        self.title = title
        self.detail = detail
    }

    /// The item's `kind`.
    public var kind: String { detail.kind }

    enum CodingKeys: String, CodingKey, CaseIterable {
        case id, kind, title
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        title = try c.decode(String.self, forKey: .title)
        detail = try ItemDetail(kind: try c.decode(String.self, forKey: .kind), from: decoder)
    }

    public func encode(to encoder: any Encoder) throws {
        var object = try detail.fields()
        object["id"] = .string(id)
        object["kind"] = .string(kind)
        object["title"] = .string(title)
        var c = encoder.singleValueContainer()
        try c.encode(object)
    }
}

/// An item's `kind` and its extra fields. An unknown kind keeps its fields
/// and renders as a generic step under the item's `title`.
public enum ItemDetail: Hashable, Sendable {
    /// Text from the model. Title `Message`. Empty in `item.started`.
    case agentMessage(text: String)
    /// A summary of the model's thinking. Title `Thinking`.
    case reasoning(text: String)
    /// A tool call. Title chosen per tool.
    case toolCall(ToolCall)
    /// A kind this build does not know, with its fields as read (without
    /// `id`, `kind` and `title`).
    case unknown(kind: String, fields: [String: JSONValue])

    public static let knownKinds = ["agent_message", "reasoning", "tool_call"]

    public var kind: String {
        switch self {
        case .agentMessage: "agent_message"
        case .reasoning: "reasoning"
        case .toolCall: "tool_call"
        case .unknown(let kind, _): kind
        }
    }

    /// The final text of an item, per delta kind, as `item.completed` gives it.
    public var finalText: (kind: DeltaKind, text: String)? {
        switch self {
        case .agentMessage(let text): (.text, text)
        case .reasoning(let text): (.reasoning, text)
        case .toolCall(let call): call.output.map { (.toolOutput, $0.text) }
        case .unknown: nil
        }
    }

    /// The delta kind this item streams, when it streams one.
    public var deltaKind: DeltaKind? {
        switch self {
        case .agentMessage: .text
        case .reasoning: .reasoning
        case .toolCall: .toolOutput
        case .unknown: nil
        }
    }

    /// Read the fields that go with `kind` from the item they are part of.
    init(kind: String, from item: any Decoder) throws {
        switch kind {
        case "agent_message": self = .agentMessage(text: try TextFields(from: item).text)
        case "reasoning": self = .reasoning(text: try TextFields(from: item).text)
        case "tool_call": self = .toolCall(try ToolCall(from: item))
        default:
            var fields = try item.singleValueContainer().decode([String: JSONValue].self)
            for key in Item.CodingKeys.allCases { fields[key.rawValue] = nil }
            self = .unknown(kind: kind, fields: fields)
        }
    }

    func fields() throws -> [String: JSONValue] {
        switch self {
        case .agentMessage(let text), .reasoning(let text): ["text": .string(text)]
        case .toolCall(let call): try JSONValue(encoding: call).objectValue ?? [:]
        case .unknown(_, let fields): fields
        }
    }
}

struct TextFields: Codable {
    var text: String
}

/// The fields of a `tool_call` item.
public struct ToolCall: Codable, Hashable, Sendable {
    /// The tool's name.
    public var tool: String
    public var channel: ToolChannel
    /// Its input, as given to the tool.
    public var input: JSONValue
    /// `running` in `item.started`.
    public var status: ToolStatus
    /// Absent in `item.started`.
    public var output: ToolOutput?
    public var exitCode: Int?
    /// The terminal the command ran in.
    public var terminalID: String?
    /// How long it ran; on completion.
    public var durationMs: Int64?
    /// The subagent that made the call: the id of the `run_subagent` item
    /// (channel `agent`) that owns it. Nil for the main agent's own calls.
    public var agentID: String?

    public init(
        tool: String, channel: ToolChannel, input: JSONValue, status: ToolStatus, output: ToolOutput? = nil,
        exitCode: Int? = nil, terminalID: String? = nil, durationMs: Int64? = nil, agentID: String? = nil
    ) {
        self.tool = tool
        self.channel = channel
        self.input = input
        self.status = status
        self.output = output
        self.exitCode = exitCode
        self.terminalID = terminalID
        self.durationMs = durationMs
        self.agentID = agentID
    }

    enum CodingKeys: String, CodingKey {
        case tool, channel, input, status, output
        case exitCode = "exit_code"
        case terminalID = "terminal_id"
        case durationMs = "duration_ms"
        case agentID = "agent_id"
    }
}

/// A tool's output as an event carries it: at most 32 KiB, the first 8 KiB
/// joined directly to the last 24 KiB.
public struct ToolOutput: Codable, Hashable, Sendable {
    public var text: String
    /// Whether text was cut.
    public var truncated: Bool
    /// The real size of the whole output, in bytes.
    public var totalBytes: Int64

    public init(text: String, truncated: Bool, totalBytes: Int64) {
        self.text = text
        self.truncated = truncated
        self.totalBytes = totalBytes
    }

    /// The event form of a whole output.
    public init(full: String) {
        let (text, truncated) = WireText.truncateToolOutput(full)
        self.init(text: text, truncated: truncated, totalBytes: Int64(full.utf8.count))
    }

    enum CodingKeys: String, CodingKey {
        case text, truncated
        case totalBytes = "total_bytes"
    }
}

// MARK: - Deltas and snapshots

/// An ephemeral delta (events.md, Ephemeral deltas; the `delta` op). Never
/// stored.
public struct Delta: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    /// The item it extends.
    public var itemID: String
    public var kind: DeltaKind
    /// Unicode scalars of this item and kind before `text`.
    public var offset: Int64
    public var text: String

    public init(threadID: UUIDString, itemID: String, kind: DeltaKind, offset: Int64, text: String) {
        self.threadID = threadID
        self.itemID = itemID
        self.kind = kind
        self.offset = offset
        self.text = text
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case itemID = "item_id"
        case kind, offset, text
    }
}

/// The snapshot of one open item in `caught_up`.
public struct OpenItem: Codable, Hashable, Sendable {
    public var itemID: String
    /// The delta kind.
    public var kind: DeltaKind
    /// The text held (the tail of it when long).
    public var text: String
    /// Unicode scalars before `text`; 0 unless the window cut the start off.
    public var textOffset: Int64

    public init(itemID: String, kind: DeltaKind, text: String, textOffset: Int64 = 0) {
        self.itemID = itemID
        self.kind = kind
        self.text = text
        self.textOffset = textOffset
    }

    enum CodingKeys: String, CodingKey {
        case itemID = "item_id"
        case kind, text
        case textOffset = "text_offset"
    }
}
