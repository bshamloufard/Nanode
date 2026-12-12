import Foundation

// Request and response bodies of the client HTTP API (client-protocol.md,
// HTTP API; nanode-proto's client/http.rs). Query strings have structs too,
// with `queryItems` for building a URL.

/// The largest message `text`, in UTF-8 bytes (413 `payload_too_large`).
public let maxMessageTextBytes = 128 * 1024
/// The largest secret value, in bytes.
public let maxSecretValueBytes = 64 * 1024
/// Default `limit` of `GET …/events`.
public let eventsPageDefault = 500
/// Largest `limit` of `GET …/events`.
public let eventsPageMax = 2000
/// More missing events than this and the server sends `resync` instead of replaying.
public let maxReplayEvents: Int64 = 2000

/// Every API error: `{"error": {"code", "message"}}`.
public struct ErrorResponse: Codable, Hashable, Sendable {
    public var error: ErrorInfo

    public init(error: ErrorInfo) { self.error = error }
    public init(code: ErrorCode, message: String) { error = ErrorInfo(code: code, message: message) }
}

// MARK: - Threads

/// A thread as the API, `baseline` and `thread.patch` carry it (the
/// contract's `Thread`; named so as not to clash with `Foundation.Thread`).
public struct NanodeThread: Codable, Hashable, Sendable, Identifiable {
    /// Chosen by the client at creation.
    public var id: UUIDString
    /// Always present.
    public var title: String
    /// Omitted for a thread without a repository.
    public var repo: RepoRef?
    public var model: String
    /// What `model` runs at; nil for the model's default.
    public var effort: String?
    public var state: ThreadState
    /// Increases on every change; a client keeps the highest it has seen.
    public var rev: Int64
    /// The newest event's `seq`.
    public var lastSeq: Int64
    /// What the user has seen.
    public var lastReadSeq: Int64
    /// Moves only on an accepted input or a daemon event.
    public var lastActivityAt: Timestamp
    public var createdAt: Timestamp
    public var archived: Bool
    /// True when it should be awake but has no machine yet.
    public var waitingForSlot: Bool
    /// When its machine pauses if nothing uses it first: set while `active`
    /// with no turn open, moved by every use.
    public var pausesAt: Timestamp?
    /// When its paused machine is shut down and only the saved work is
    /// kept: set while `warm`.
    public var shutsDownAt: Timestamp?
    public var usage: Usage
    /// The thread whose agent started this one; nil for a thread a person
    /// started. A `thread.patch` without it follows when the parent is
    /// deleted.
    public var parentThreadID: UUIDString?
    /// What runs the agent, fixed at creation (decision 0032). Nil from a
    /// server before it, which only ran Pi: read it through ``runsOn``.
    public var harness: Harness?

    /// The harness, Pi when the server did not say.
    public var runsOn: Harness { harness ?? .pi }

    public init(
        id: UUIDString, title: String, repo: RepoRef? = nil, model: String, effort: String? = nil,
        state: ThreadState, harness: Harness? = .pi, rev: Int64,
        lastSeq: Int64, lastReadSeq: Int64, lastActivityAt: Timestamp, createdAt: Timestamp,
        archived: Bool = false, waitingForSlot: Bool = false, pausesAt: Timestamp? = nil,
        shutsDownAt: Timestamp? = nil, usage: Usage = Usage(), parentThreadID: UUIDString? = nil
    ) {
        self.id = id
        self.title = title
        self.repo = repo
        self.model = model
        self.effort = effort
        self.state = state
        self.harness = harness
        self.rev = rev
        self.lastSeq = lastSeq
        self.lastReadSeq = lastReadSeq
        self.lastActivityAt = lastActivityAt
        self.createdAt = createdAt
        self.archived = archived
        self.waitingForSlot = waitingForSlot
        self.pausesAt = pausesAt
        self.shutsDownAt = shutsDownAt
        self.usage = usage
        self.parentThreadID = parentThreadID
    }

    /// Unread means `last_seq > last_read_seq`.
    public var isUnread: Bool { lastSeq > lastReadSeq }

    enum CodingKeys: String, CodingKey {
        case id, title, repo, model, effort, state, harness, rev
        case lastSeq = "last_seq"
        case lastReadSeq = "last_read_seq"
        case lastActivityAt = "last_activity_at"
        case createdAt = "created_at"
        case archived
        case waitingForSlot = "waiting_for_slot"
        case pausesAt = "pauses_at"
        case shutsDownAt = "shuts_down_at"
        case usage
        case parentThreadID = "parent_thread_id"
    }
}

/// A message to send: the body of `POST …/messages` and `message` in
/// `POST /v1/threads`.
public struct NewMessage: Codable, Hashable, Sendable {
    /// The idempotency key: a fresh lower-cased UUID per message.
    public var clientMsgID: String
    /// At most 128 KiB.
    public var text: String
    /// Default `queue` when absent.
    public var mode: MessageMode?

    public init(clientMsgID: String, text: String, mode: MessageMode? = nil) {
        self.clientMsgID = clientMsgID
        self.text = text
        self.mode = mode
    }

    enum CodingKeys: String, CodingKey {
        case clientMsgID = "client_msg_id"
        case text, mode
    }
}

/// `POST /v1/threads`.
public struct CreateThreadRequest: Codable, Hashable, Sendable {
    /// A UUID the client chooses; the idempotency key.
    public var id: UUIDString
    public var title: String?
    /// `base_branch` may be left out: the control plane fills in the default.
    public var repo: RepoRef?
    /// The user's default when absent.
    public var model: String?
    /// One of the model's `efforts`; the model's default when absent.
    public var effort: String?
    /// A first message.
    public var message: NewMessage?
    /// The thread this one is started from: one of the user's own that has
    /// no parent itself (else 404 `thread_not_found` or 400
    /// `invalid_request`).
    public var parentThreadID: UUIDString?

    public init(
        id: UUIDString, title: String? = nil, repo: RepoRef? = nil, model: String? = nil, effort: String? = nil,
        message: NewMessage? = nil, parentThreadID: UUIDString? = nil
    ) {
        self.id = id
        self.title = title
        self.repo = repo
        self.model = model
        self.effort = effort
        self.message = message
        self.parentThreadID = parentThreadID
    }

    enum CodingKeys: String, CodingKey {
        case id, title, repo, model, effort, message
        case parentThreadID = "parent_thread_id"
    }
}

/// Query of `GET /v1/threads`.
public struct ListThreadsQuery: Codable, Hashable, Sendable {
    /// Default false.
    public var includeArchived: Bool?

    public init(includeArchived: Bool? = nil) { self.includeArchived = includeArchived }

    public var queryItems: [URLQueryItem] {
        includeArchived.map { [URLQueryItem(name: "include_archived", value: $0 ? "true" : "false")] } ?? []
    }

    enum CodingKeys: String, CodingKey {
        case includeArchived = "include_archived"
    }
}

/// `GET /v1/threads`: newest activity first.
public struct ThreadList: Codable, Hashable, Sendable {
    public var threads: [NanodeThread]

    public init(threads: [NanodeThread]) { self.threads = threads }
}

/// `PATCH /v1/threads/{id}`.
public struct PatchThreadRequest: Codable, Hashable, Sendable {
    public var title: String?
    public var archived: Bool?
    /// What the thread runs on from its next turn. Without `effort` it
    /// runs at the model's default.
    public var model: String?
    /// One of the model's `efforts`; without `model` the thread keeps its model.
    public var effort: String?

    public init(title: String? = nil, archived: Bool? = nil, model: String? = nil, effort: String? = nil) {
        self.title = title
        self.archived = archived
        self.model = model
        self.effort = effort
    }
}

/// `PUT /v1/threads/{id}/read`.
public struct MarkReadRequest: Codable, Hashable, Sendable {
    /// The newest `seq` the user has seen.
    public var seq: Int64

    public init(seq: Int64) { self.seq = seq }
}

/// Query of `GET /v1/threads/{id}/events`. Give `afterSeq` or `beforeSeq`,
/// not both.
public struct EventsQuery: Codable, Hashable, Sendable {
    /// Events with `seq` above this. Default 0 when `beforeSeq` is absent.
    public var afterSeq: Int64?
    /// The last `limit` events with `seq` below this, still ascending.
    public var beforeSeq: Int64?
    /// Default 500; clamped into 1…2000.
    public var limit: Int?

    public init(afterSeq: Int64? = nil, beforeSeq: Int64? = nil, limit: Int? = nil) {
        self.afterSeq = afterSeq
        self.beforeSeq = beforeSeq
        self.limit = limit
    }

    public static func after(_ seq: Int64, limit: Int? = nil) -> EventsQuery {
        EventsQuery(afterSeq: seq, limit: limit)
    }

    public static func before(_ seq: Int64, limit: Int? = nil) -> EventsQuery {
        EventsQuery(beforeSeq: seq, limit: limit)
    }

    public var queryItems: [URLQueryItem] {
        var items: [URLQueryItem] = []
        if let afterSeq { items.append(URLQueryItem(name: "after_seq", value: String(afterSeq))) }
        if let beforeSeq { items.append(URLQueryItem(name: "before_seq", value: String(beforeSeq))) }
        if let limit { items.append(URLQueryItem(name: "limit", value: String(limit))) }
        return items
    }

    /// Which way a page reads.
    public enum Resolved: Hashable, Sendable {
        /// The first `limit` events with `seq > after`.
        case after(Int64, limit: Int)
        /// The last `limit` events with `seq < before`, in ascending order.
        case before(Int64, limit: Int)
    }

    /// The page asked for, with defaults applied, or `invalid_request` when
    /// both bounds are given.
    public func resolve() -> Result<Resolved, ErrorCode> {
        let limit = min(max(self.limit ?? eventsPageDefault, 1), eventsPageMax)
        switch (afterSeq, beforeSeq) {
        case (.some, .some): return .failure(.invalidRequest)
        case (nil, .some(let before)): return .success(.before(before, limit: limit))
        case (let after, nil): return .success(.after(after ?? 0, limit: limit))
        }
    }

    enum CodingKeys: String, CodingKey {
        case afterSeq = "after_seq"
        case beforeSeq = "before_seq"
        case limit
    }
}

/// `GET /v1/threads/{id}/events`.
public struct EventsPage: Codable, Hashable, Sendable {
    /// Ascending `seq`.
    public var events: [Event]
    /// The thread's newest `seq` at the time of the call.
    public var lastSeq: Int64

    public init(events: [Event], lastSeq: Int64) {
        self.events = events
        self.lastSeq = lastSeq
    }

    /// A page that starts at `seq` 1 is the start of the history.
    public var reachesStart: Bool { events.first?.seq == 1 }

    enum CodingKeys: String, CodingKey {
        case events
        case lastSeq = "last_seq"
    }
}

/// `POST /v1/threads/{id}/messages` answer (202).
public struct MessageAccepted: Codable, Hashable, Sendable {
    /// The `seq` of the `message.user` event.
    public var seq: Int64

    public init(seq: Int64) { self.seq = seq }
}

/// `POST /v1/threads/{id}/approvals/{approval_id}`.
public struct DecideApprovalRequest: Codable, Hashable, Sendable {
    /// `approved` or `denied`.
    public var decision: ApprovalDecision

    public init(decision: ApprovalDecision) { self.decision = decision }
}

/// `GET …/artifacts/{artifact_id}/url`: a signed URL, good for five minutes.
/// Fetch it with no `Authorization` header and never keep it.
public struct SignedURL: Codable, Hashable, Sendable {
    public var url: Secret
    public var expiresAt: Timestamp

    public init(url: Secret, expiresAt: Timestamp) {
        self.url = url
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case url
        case expiresAt = "expires_at"
    }
}

// MARK: - Files and diff

/// Query of `GET /v1/threads/{id}/files`.
public struct FilesQuery: Codable, Hashable, Sendable {
    /// The path to list or read; the workspace itself when omitted from the
    /// request.
    public var path: String

    public init(path: String) { self.path = path }

    public var queryItems: [URLQueryItem] { [URLQueryItem(name: "path", value: path)] }
}

/// `GET /v1/threads/{id}/files`: a directory listing or a file's contents,
/// told apart by the presence of `entries`.
public enum FilesResponse: Codable, Hashable, Sendable {
    case directory(DirectoryListing)
    case file(FileContents)

    enum Probe: String, CodingKey { case entries }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: Probe.self)
        if c.contains(.entries) {
            self = .directory(try DirectoryListing(from: decoder))
        } else {
            self = .file(try FileContents(from: decoder))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        switch self {
        case .directory(let d): try d.encode(to: encoder)
        case .file(let f): try f.encode(to: encoder)
        }
    }
}

/// A directory listing.
public struct DirectoryListing: Codable, Hashable, Sendable {
    /// Sorted by name; at most 2,000.
    public var entries: [DirEntry]
    /// Whether the directory holds more entries than were listed.
    public var truncated: Bool

    public init(entries: [DirEntry], truncated: Bool = false) {
        self.entries = entries
        self.truncated = truncated
    }

    enum CodingKeys: String, CodingKey { case entries, truncated }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        entries = try c.decode([DirEntry].self, forKey: .entries)
        truncated = try c.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(entries, forKey: .entries)
        if truncated { try c.encode(true, forKey: .truncated) }
    }
}

/// What a directory entry is.
public struct FileKind: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let file: Self = "file"
    public static let directory: Self = "directory"
    public static let symlink: Self = "symlink"
    public static let other: Self = "other"

    public static let known: [Self] = [.file, .directory, .symlink, .other]
}

/// One entry of a directory.
public struct DirEntry: Codable, Hashable, Sendable {
    public var name: String
    public var kind: FileKind
    /// Omitted for a directory.
    public var bytes: Int64?

    public init(name: String, kind: FileKind, bytes: Int64? = nil) {
        self.name = name
        self.kind = kind
        self.bytes = bytes
    }
}

/// A file's contents.
public struct FileContents: Codable, Hashable, Sendable {
    public var path: String
    public var bytes: Int64
    /// Absent for a file that is not text.
    public var text: String?
    /// Whether `text` was cut.
    public var truncated: Bool

    public init(path: String, bytes: Int64, text: String? = nil, truncated: Bool = false) {
        self.path = path
        self.bytes = bytes
        self.text = text
        self.truncated = truncated
    }
}

/// `GET /v1/threads/{id}/diff`.
public struct DiffResponse: Codable, Hashable, Sendable {
    /// One per repository.
    public var repos: [RepoDiff]

    public init(repos: [RepoDiff]) { self.repos = repos }
}

/// One repository's diff against its base.
public struct RepoDiff: Codable, Hashable, Sendable {
    /// The repository's directory.
    public var path: String
    /// The base commit id (git's empty-tree id for a repository with no commit).
    public var base: String
    /// The unified diff.
    public var diff: String
    public var truncated: Bool

    public init(path: String, base: String, diff: String, truncated: Bool = false) {
        self.path = path
        self.base = base
        self.diff = diff
        self.truncated = truncated
    }
}

// MARK: - Background tasks

/// The default `limit` of a task output read, in bytes.
public let taskOutputDefaultBytes: Int64 = 64 * 1024
/// The largest `limit` of a task output read, in bytes; a larger one is cut
/// to this.
public let taskOutputMaxBytes: Int64 = 256 * 1024

/// `GET /v1/threads/{id}/tasks`.
public struct TaskList: Codable, Hashable, Sendable {
    /// The running tasks and the ended ones the machine still remembers.
    public var tasks: [TaskInfo]

    public init(tasks: [TaskInfo]) { self.tasks = tasks }
}

/// Query of `GET /v1/threads/{id}/tasks/{task_id}/output`. Offsets count
/// bytes of the task's log.
public struct TaskOutputQuery: Codable, Hashable, Sendable {
    /// Where to start; nil for the last `limit` bytes (the first read of a
    /// task's output).
    public var offset: Int64?
    /// The most bytes to return: ``taskOutputDefaultBytes`` when nil, at
    /// most ``taskOutputMaxBytes``.
    public var limit: Int64?

    public init(offset: Int64? = nil, limit: Int64? = nil) {
        self.offset = offset
        self.limit = limit
    }

    public var queryItems: [URLQueryItem] {
        var items: [URLQueryItem] = []
        if let offset { items.append(URLQueryItem(name: "offset", value: String(offset))) }
        if let limit { items.append(URLQueryItem(name: "limit", value: String(limit))) }
        return items
    }
}

/// `GET /v1/threads/{id}/tasks/{task_id}/output`: a slice of a task's log.
public struct TaskOutput: Codable, Hashable, Sendable {
    public var taskID: String
    /// The bytes read, as UTF-8 with a broken character replaced and secrets
    /// replaced with `[redacted:NAME]`. Raw process output: it may hold
    /// terminal escape codes.
    public var text: String
    /// Where `text` starts in the log, in bytes.
    public var offset: Int64
    /// Where the next read starts: the end of what was read. To follow a
    /// running task, read again from here.
    public var nextOffset: Int64
    /// The log's size now.
    public var totalBytes: Int64
    public var state: TaskState
    /// Its process's exit code, when it exited.
    public var exitCode: Int?

    public init(
        taskID: String, text: String, offset: Int64, nextOffset: Int64, totalBytes: Int64, state: TaskState,
        exitCode: Int? = nil
    ) {
        self.taskID = taskID
        self.text = text
        self.offset = offset
        self.nextOffset = nextOffset
        self.totalBytes = totalBytes
        self.state = state
        self.exitCode = exitCode
    }

    enum CodingKeys: String, CodingKey {
        case taskID = "task_id"
        case text, offset
        case nextOffset = "next_offset"
        case totalBytes = "total_bytes"
        case state
        case exitCode = "exit_code"
    }
}

/// `POST /v1/threads/{id}/tasks/{task_id}/stop`.
public struct TaskStopped: Codable, Hashable, Sendable {
    /// The task as it is after the stop. Stopping one that had ended does
    /// nothing and answers it as it is.
    public var task: TaskInfo

    public init(task: TaskInfo) { self.task = task }
}

// MARK: - Desktop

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

// MARK: - Account

/// `GET /v1/me`.
public struct Me: Codable, Hashable, Sendable {
    public var userID: UUIDString
    public var settings: Settings
    public var limits: Limits

    public init(userID: UUIDString, settings: Settings, limits: Limits) {
        self.userID = userID
        self.settings = settings
        self.limits = limits
    }

    enum CodingKeys: String, CodingKey {
        case userID = "user_id"
        case settings, limits
    }
}

/// A user's settings, as `GET /v1/me` and `PATCH /v1/me/settings` return them.
public struct Settings: Codable, Hashable, Sendable {
    /// 60 to 86400; default 300.
    public var idleToWarmSecs: Int64
    /// 3600 to 2592000; default 259200.
    public var warmToColdSecs: Int64
    /// 1 to `limits.maxActiveThreads`; default 5.
    public var maxActiveThreads: Int
    /// 300 to 86400; default 7200.
    public var maxTurnSecs: Int64
    /// Micro-dollars; 0 means none.
    public var threadBudgetUSDMicros: Int64
    /// Micro-dollars; 0 means none.
    public var monthlyBudgetUSDMicros: Int64
    /// An `id` from `GET /v1/models`.
    public var defaultModel: String
    public var notify: Notify

    public init(
        idleToWarmSecs: Int64 = 300, warmToColdSecs: Int64 = 259_200, maxActiveThreads: Int = 5,
        maxTurnSecs: Int64 = 7200, threadBudgetUSDMicros: Int64 = 0, monthlyBudgetUSDMicros: Int64 = 0,
        defaultModel: String, notify: Notify = Notify()
    ) {
        self.idleToWarmSecs = idleToWarmSecs
        self.warmToColdSecs = warmToColdSecs
        self.maxActiveThreads = maxActiveThreads
        self.maxTurnSecs = maxTurnSecs
        self.threadBudgetUSDMicros = threadBudgetUSDMicros
        self.monthlyBudgetUSDMicros = monthlyBudgetUSDMicros
        self.defaultModel = defaultModel
        self.notify = notify
    }

    enum CodingKeys: String, CodingKey {
        case idleToWarmSecs = "idle_to_warm_secs"
        case warmToColdSecs = "warm_to_cold_secs"
        case maxActiveThreads = "max_active_threads"
        case maxTurnSecs = "max_turn_secs"
        case threadBudgetUSDMicros = "thread_budget_usd_micros"
        case monthlyBudgetUSDMicros = "monthly_budget_usd_micros"
        case defaultModel = "default_model"
        case notify
    }
}

/// Which pushes a user wants. All true by default.
public struct Notify: Codable, Hashable, Sendable {
    public var turnDone: Bool
    public var needsInput: Bool
    public var artifact: Bool

    public init(turnDone: Bool = true, needsInput: Bool = true, artifact: Bool = true) {
        self.turnDone = turnDone
        self.needsInput = needsInput
        self.artifact = artifact
    }

    enum CodingKeys: String, CodingKey {
        case turnDone = "turn_done"
        case needsInput = "needs_input"
        case artifact
    }
}

/// `PATCH /v1/me/settings`: any of the settings; `notify` may hold only some
/// of its flags.
public struct SettingsPatch: Codable, Hashable, Sendable {
    public var idleToWarmSecs: Int64?
    public var warmToColdSecs: Int64?
    public var maxActiveThreads: Int?
    public var maxTurnSecs: Int64?
    public var threadBudgetUSDMicros: Int64?
    public var monthlyBudgetUSDMicros: Int64?
    public var defaultModel: String?
    public var notify: NotifyPatch?

    public init(
        idleToWarmSecs: Int64? = nil, warmToColdSecs: Int64? = nil, maxActiveThreads: Int? = nil,
        maxTurnSecs: Int64? = nil, threadBudgetUSDMicros: Int64? = nil, monthlyBudgetUSDMicros: Int64? = nil,
        defaultModel: String? = nil, notify: NotifyPatch? = nil
    ) {
        self.idleToWarmSecs = idleToWarmSecs
        self.warmToColdSecs = warmToColdSecs
        self.maxActiveThreads = maxActiveThreads
        self.maxTurnSecs = maxTurnSecs
        self.threadBudgetUSDMicros = threadBudgetUSDMicros
        self.monthlyBudgetUSDMicros = monthlyBudgetUSDMicros
        self.defaultModel = defaultModel
        self.notify = notify
    }

    /// Check every range the contract gives, except `default_model`, which
    /// is checked against the model list (`unknown_model`).
    public func checkRanges(limits: Limits) -> ErrorCode? {
        func within<T: Comparable>(_ v: T?, _ lo: T, _ hi: T) -> Bool { v.map { $0 >= lo && $0 <= hi } ?? true }
        let ok =
            within(idleToWarmSecs, 60, 86_400) && within(warmToColdSecs, 3_600, 2_592_000)
            && within(maxActiveThreads, 1, limits.maxActiveThreads) && within(maxTurnSecs, 300, 86_400)
            && (threadBudgetUSDMicros.map { $0 >= 0 } ?? true) && (monthlyBudgetUSDMicros.map { $0 >= 0 } ?? true)
        return ok ? nil : .settingOutOfRange
    }

    /// Apply the patch to settings (for an optimistic update).
    public func apply(to settings: inout Settings) {
        if let v = idleToWarmSecs { settings.idleToWarmSecs = v }
        if let v = warmToColdSecs { settings.warmToColdSecs = v }
        if let v = maxActiveThreads { settings.maxActiveThreads = v }
        if let v = maxTurnSecs { settings.maxTurnSecs = v }
        if let v = threadBudgetUSDMicros { settings.threadBudgetUSDMicros = v }
        if let v = monthlyBudgetUSDMicros { settings.monthlyBudgetUSDMicros = v }
        if let v = defaultModel { settings.defaultModel = v }
        if let n = notify {
            if let v = n.turnDone { settings.notify.turnDone = v }
            if let v = n.needsInput { settings.notify.needsInput = v }
            if let v = n.artifact { settings.notify.artifact = v }
        }
    }

    enum CodingKeys: String, CodingKey {
        case idleToWarmSecs = "idle_to_warm_secs"
        case warmToColdSecs = "warm_to_cold_secs"
        case maxActiveThreads = "max_active_threads"
        case maxTurnSecs = "max_turn_secs"
        case threadBudgetUSDMicros = "thread_budget_usd_micros"
        case monthlyBudgetUSDMicros = "monthly_budget_usd_micros"
        case defaultModel = "default_model"
        case notify
    }
}

/// Part of `notify` in a settings patch.
public struct NotifyPatch: Codable, Hashable, Sendable {
    public var turnDone: Bool?
    public var needsInput: Bool?
    public var artifact: Bool?

    public init(turnDone: Bool? = nil, needsInput: Bool? = nil, artifact: Bool? = nil) {
        self.turnDone = turnDone
        self.needsInput = needsInput
        self.artifact = artifact
    }

    enum CodingKeys: String, CodingKey {
        case turnDone = "turn_done"
        case needsInput = "needs_input"
        case artifact
    }
}

/// The server's caps (`limits` in `GET /v1/me`). Caps added later are ignored.
public struct Limits: Codable, Hashable, Sendable {
    /// The largest `max_active_threads` a user may set.
    public var maxActiveThreads: Int
    /// Whether `DELETE /v1/me` also deletes the sign-in user. Absent from an
    /// older server: false.
    public var deletesSignIn: Bool

    public init(maxActiveThreads: Int, deletesSignIn: Bool = false) {
        self.maxActiveThreads = maxActiveThreads
        self.deletesSignIn = deletesSignIn
    }

    enum CodingKeys: String, CodingKey {
        case maxActiveThreads = "max_active_threads"
        case deletesSignIn = "deletes_sign_in"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        maxActiveThreads = try c.decode(Int.self, forKey: .maxActiveThreads)
        deletesSignIn = try c.decodeIfPresent(Bool.self, forKey: .deletesSignIn) ?? false
    }
}

/// Query of `GET /v1/usage`.
public struct UsageQuery: Codable, Hashable, Sendable {
    /// Start of the period, inclusive.
    public var from: Timestamp?
    /// End of the period, exclusive.
    public var to: Timestamp?

    public init(from: Timestamp? = nil, to: Timestamp? = nil) {
        self.from = from
        self.to = to
    }

    public var queryItems: [URLQueryItem] {
        var items: [URLQueryItem] = []
        if let from { items.append(URLQueryItem(name: "from", value: from.rfc3339)) }
        if let to { items.append(URLQueryItem(name: "to", value: to.rfc3339)) }
        return items
    }
}

/// `GET /v1/usage`.
public struct UsageReport: Codable, Hashable, Sendable {
    /// Includes what deleted threads spent.
    public var total: Usage
    public var threads: [ThreadUsage]

    public init(total: Usage, threads: [ThreadUsage]) {
        self.total = total
        self.threads = threads
    }
}

/// One thread's line in a usage report.
public struct ThreadUsage: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    public var title: String
    public var usage: Usage

    public init(threadID: UUIDString, title: String, usage: Usage) {
        self.threadID = threadID
        self.title = title
        self.usage = usage
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case title, usage
    }
}

/// `GET /v1/models`.
public struct ModelList: Codable, Hashable, Sendable {
    public var models: [ModelInfo]

    public init(models: [ModelInfo]) { self.models = models }
}

/// A model a thread may use.
public struct ModelInfo: Codable, Hashable, Sendable, Identifiable {
    /// What `model` fields hold.
    public var id: String
    /// For people: "Opus 5.5".
    public var name: String
    /// A line on what it is for.
    public var description: String?
    /// The efforts it takes, least first; empty when it takes none.
    public var efforts: [String]
    /// What it runs at when a thread names no effort.
    public var defaultEffort: String?
    /// In the picker's first list; the rest are "More models".
    public var featured: Bool
    /// Who runs it. A server older than model accounts names none: Anthropic.
    public var provider: ModelProvider
    /// Whether this user can run it now: an account of theirs for its
    /// provider is connected, or the server has a key of its own for it.
    /// A server older than model accounts says nothing: every model it
    /// lists runs.
    public var available: Bool

    public init(
        id: String, name: String, description: String? = nil, efforts: [String] = [], defaultEffort: String? = nil,
        featured: Bool = false, provider: ModelProvider = .anthropic, available: Bool = true
    ) {
        self.id = id
        self.name = name
        self.description = description
        self.efforts = efforts
        self.defaultEffort = defaultEffort
        self.featured = featured
        self.provider = provider
        self.available = available
    }

    enum CodingKeys: String, CodingKey {
        case id, name, description, efforts, featured, provider, available
        case defaultEffort = "default_effort"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        description = try c.decodeIfPresent(String.self, forKey: .description)
        efforts = try c.decodeIfPresent([String].self, forKey: .efforts) ?? []
        defaultEffort = try c.decodeIfPresent(String.self, forKey: .defaultEffort)
        featured = try c.decodeIfPresent(Bool.self, forKey: .featured) ?? false
        provider = try c.decodeIfPresent(ModelProvider.self, forKey: .provider) ?? .anthropic
        available = try c.decodeIfPresent(Bool.self, forKey: .available) ?? true
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try c.encode(name, forKey: .name)
        try c.encodeIfPresent(description, forKey: .description)
        if !efforts.isEmpty { try c.encode(efforts, forKey: .efforts) }
        try c.encodeIfPresent(defaultEffort, forKey: .defaultEffort)
        try c.encode(featured, forKey: .featured)
        try c.encode(provider, forKey: .provider)
        try c.encode(available, forKey: .available)
    }
}

// MARK: - Model accounts

/// A model provider (client-protocol.md, Model accounts).
public struct ModelProvider: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let anthropic: Self = "anthropic"
    public static let openai: Self = "openai"

    public static let known: [Self] = [.anthropic, .openai]
}

/// How a model account connects: a key, or a ChatGPT plan's sign-in.
public struct ModelAccountKind: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let apiKey: Self = "api_key"
    /// A ChatGPT plan, through Sign in with ChatGPT (OpenAI only).
    public static let chatgpt: Self = "chatgpt"
    /// A Claude plan, run by the real Claude Code with a token the user made
    /// with `claude setup-token` (Anthropic only; decision 0032). Offered in
    /// `methods`, never an account's kind: the plan is ``ProviderAccount/claudePlan``.
    public static let claudePlan: Self = "claude_plan"

    public static let known: [Self] = [.apiKey, .chatgpt, .claudePlan]
}

/// Whether a Claude plan can run threads now.
public struct ClaudePlanStatus: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let ok: Self = "ok"
    /// Anthropic refused the token: the user makes a new one.
    public static let needsSignIn: Self = "needs_sign_in"
    /// Used up until ``ClaudePlan/resetsAt``; the user's API key, if any, runs meanwhile.
    public static let limited: Self = "limited"

    public static let known: [Self] = [.ok, .needsSignIn, .limited]
}

/// The user's Claude plan, kept beside their Anthropic key. Its token is never sent.
public struct ClaudePlan: Codable, Hashable, Sendable {
    public var connectedAt: Timestamp
    public var status: ClaudePlanStatus
    public var resetsAt: Timestamp?

    public init(connectedAt: Timestamp, status: ClaudePlanStatus = .ok, resetsAt: Timestamp? = nil) {
        self.connectedAt = connectedAt
        self.status = status
        self.resetsAt = resetsAt
    }

    enum CodingKeys: String, CodingKey {
        case status
        case connectedAt = "connected_at"
        case resetsAt = "resets_at"
    }
}

/// Whether the provider still accepts an account.
public struct ModelAccountStatus: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let ok: Self = "ok"
    /// A key revoked, a sign-in ended: the user connects again.
    public static let needsSignIn: Self = "needs_sign_in"

    public static let known: [Self] = [.ok, .needsSignIn]
}

/// The user's own access to one provider. Its credential is never sent.
public struct ModelAccount: Codable, Hashable, Sendable {
    public var kind: ModelAccountKind
    /// What a person recognises it by: a key's ends, a sign-in's email.
    public var label: String
    /// A ChatGPT plan's name as OpenAI writes it ("plus"), when OpenAI says.
    public var plan: String?
    public var connectedAt: Timestamp
    public var status: ModelAccountStatus

    public init(kind: ModelAccountKind, label: String, plan: String? = nil, connectedAt: Timestamp,
                status: ModelAccountStatus = .ok) {
        self.kind = kind
        self.label = label
        self.plan = plan
        self.connectedAt = connectedAt
        self.status = status
    }

    enum CodingKeys: String, CodingKey {
        case kind, label, plan, status
        case connectedAt = "connected_at"
    }
}

/// One provider as the server runs it for this user.
public struct ProviderAccount: Codable, Hashable, Sendable {
    public var provider: ModelProvider
    /// For people: "OpenAI".
    public var name: String
    /// The ways this server lets the user connect, in the order a page offers them.
    public var methods: [ModelAccountKind]
    /// The server runs this provider's models on a key of its own for a
    /// user with no account.
    public var serverKey: Bool
    /// Absent when the user has none.
    public var account: ModelAccount?
    /// The user's Claude plan (Anthropic only); absent when they have none.
    public var claudePlan: ClaudePlan?

    public init(provider: ModelProvider, name: String, methods: [ModelAccountKind], serverKey: Bool = false,
                account: ModelAccount? = nil, claudePlan: ClaudePlan? = nil) {
        self.provider = provider
        self.name = name
        self.methods = methods
        self.serverKey = serverKey
        self.account = account
        self.claudePlan = claudePlan
    }

    enum CodingKeys: String, CodingKey {
        case provider, name, methods, account
        case serverKey = "server_key"
        case claudePlan = "claude_plan"
    }
}

/// `GET /v1/model-accounts`.
public struct ProviderAccountList: Codable, Hashable, Sendable {
    public var providers: [ProviderAccount]

    public init(providers: [ProviderAccount]) { self.providers = providers }
}

/// `PUT /v1/model-accounts/{provider}/api-key`.
public struct PutAPIKeyRequest: Codable, Hashable, Sendable {
    public var key: Secret

    public init(key: Secret) { self.key = key }
}

/// `PUT /v1/model-accounts/anthropic/claude-plan`: what `claude setup-token` printed.
public struct PutClaudePlanRequest: Codable, Hashable, Sendable {
    public var token: Secret

    public init(token: Secret) { self.token = token }
}

/// `POST /v1/model-accounts/openai/chatgpt`.
public struct ChatGPTSignInRequest: Codable, Hashable, Sendable {
    /// `http://127.0.0.1:<port>/auth/callback`: where the client listens.
    public var redirectURI: String

    public init(redirectURI: String) { self.redirectURI = redirectURI }

    enum CodingKeys: String, CodingKey {
        case redirectURI = "redirect_uri"
    }
}

/// The answer to ``ChatGPTSignInRequest``: where the user signs in.
public struct ChatGPTSignInStart: Codable, Hashable, Sendable {
    /// Carries the sign-in's `state`: a credential for ten minutes.
    public var authorizeURL: Secret
    public var expiresAt: Timestamp

    public init(authorizeURL: Secret, expiresAt: Timestamp) {
        self.authorizeURL = authorizeURL
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case authorizeURL = "authorize_url"
        case expiresAt = "expires_at"
    }
}

/// `POST /v1/model-accounts/openai/chatgpt/finish`: the query OpenAI sent
/// to the client's loopback address.
public struct ChatGPTSignInFinish: Codable, Hashable, Sendable {
    public var state: Secret
    public var code: Secret
    /// The client id OpenAI issued, when the callback carries one: a first
    /// sign-in always does, a later one (reusing the id) may not.
    public var clientID: String?

    public init(state: Secret, code: Secret, clientID: String?) {
        self.state = state
        self.code = code
        self.clientID = clientID
    }

    enum CodingKeys: String, CodingKey {
        case state, code
        case clientID = "client_id"
    }
}

// MARK: - Devices and secrets

/// Which APNs environment a device token belongs to.
public struct APNSEnvironment: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// Development builds.
    public static let sandbox: Self = "sandbox"
    /// App Store and TestFlight builds.
    public static let production: Self = "production"

    public static let known: [Self] = [.sandbox, .production]
}

/// `PUT /v1/devices/{device_id}`.
public struct RegisterDeviceRequest: Codable, Hashable, Sendable {
    /// The APNs device token, in hex.
    public var apnsToken: Secret
    public var environment: APNSEnvironment
    /// The app's bundle id.
    public var bundleID: String

    public init(apnsToken: Secret, environment: APNSEnvironment, bundleID: String) {
        self.apnsToken = apnsToken
        self.environment = environment
        self.bundleID = bundleID
    }

    enum CodingKeys: String, CodingKey {
        case apnsToken = "apns_token"
        case environment
        case bundleID = "bundle_id"
    }
}

/// `GET /v1/secrets`. Values are never returned.
public struct SecretList: Codable, Hashable, Sendable {
    public var secrets: [SecretInfo]

    public init(secrets: [SecretInfo]) { self.secrets = secrets }
}

/// A secret's name and age.
public struct SecretInfo: Codable, Hashable, Sendable {
    /// Matches `[A-Z_][A-Z0-9_]{0,63}`.
    public var name: String
    public var updatedAt: Timestamp

    public init(name: String, updatedAt: Timestamp) {
        self.name = name
        self.updatedAt = updatedAt
    }

    enum CodingKeys: String, CodingKey {
        case name
        case updatedAt = "updated_at"
    }
}

/// `PUT /v1/secrets/{name}`.
public struct PutSecretRequest: Codable, Hashable, Sendable {
    /// 1 byte to 64 KiB, no NUL byte.
    public var value: Secret

    public init(value: Secret) { self.value = value }
}

public enum SecretName {
    /// Whether `name` is a valid secret name: `[A-Z_][A-Z0-9_]{0,63}`.
    public static func isValid(_ name: String) -> Bool {
        let bytes = Array(name.utf8)
        guard let first = bytes.first, bytes.count <= 64 else { return false }
        func upper(_ b: UInt8) -> Bool { b >= 0x41 && b <= 0x5A }
        func digit(_ b: UInt8) -> Bool { b >= 0x30 && b <= 0x39 }
        return (upper(first) || first == 0x5F) && bytes.dropFirst().allSatisfy { upper($0) || digit($0) || $0 == 0x5F }
    }

    /// Whether `name` is one a secret may not have (client-protocol.md, Secrets).
    public static func isReserved(_ name: String) -> Bool {
        let names: Set<String> = [
            "PATH", "HOME", "USER", "SHELL", "TERM", "ENV", "BASH_ENV", "PROMPT_COMMAND", "PS0", "PS1", "HTTP_PROXY",
            "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY", "NODE_OPTIONS", "NODE_EXTRA_CA_CERTS", "SSL_CERT_FILE",
            "SSL_CERT_DIR", "CURL_CA_BUNDLE", "REQUESTS_CA_BUNDLE", "GIT_SSH_COMMAND", "GIT_PROXY_COMMAND",
            "GIT_ASKPASS", "GIT_TERMINAL_PROMPT",
        ]
        let prefixes = ["NANODE_", "PI_", "LD_", "GIT_CONFIG_"]
        return names.contains(name) || prefixes.contains { name.hasPrefix($0) }
    }
}

// MARK: - GitHub

/// `GET /v1/github/repos`.
public struct GitHubRepos: Codable, Hashable, Sendable {
    /// Absent when nothing is linked.
    public var githubLogin: String?
    public var installations: [GitHubInstallation]

    public init(githubLogin: String? = nil, installations: [GitHubInstallation]) {
        self.githubLogin = githubLogin
        self.installations = installations
    }

    enum CodingKeys: String, CodingKey {
        case githubLogin = "github_login"
        case installations
    }
}

/// One installation of the GitHub App.
public struct GitHubInstallation: Codable, Hashable, Sendable {
    /// GitHub's integer id.
    public var installationID: Int64
    /// The account it is installed on (its login).
    public var account: String
    public var repos: [GitHubRepo]

    public init(installationID: Int64, account: String, repos: [GitHubRepo]) {
        self.installationID = installationID
        self.account = account
        self.repos = repos
    }

    enum CodingKeys: String, CodingKey {
        case installationID = "installation_id"
        case account, repos
    }
}

/// A repository an installation reaches.
public struct GitHubRepo: Codable, Hashable, Sendable {
    public var owner: String
    public var name: String
    public var defaultBranch: String

    public init(owner: String, name: String, defaultBranch: String) {
        self.owner = owner
        self.name = name
        self.defaultBranch = defaultBranch
    }

    enum CodingKeys: String, CodingKey {
        case owner, name
        case defaultBranch = "default_branch"
    }
}

/// `GET /v1/github/install-url`. Both URLs carry the linking `state`: they
/// are credentials for ten minutes.
public struct InstallURL: Codable, Hashable, Sendable {
    public var url: Secret
    public var authorizeURL: Secret
    public var expiresAt: Timestamp

    public init(url: Secret, authorizeURL: Secret, expiresAt: Timestamp) {
        self.url = url
        self.authorizeURL = authorizeURL
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case url
        case authorizeURL = "authorize_url"
        case expiresAt = "expires_at"
    }
}

/// `POST /v1/github/link`.
public struct GitHubLinkRequest: Codable, Hashable, Sendable {
    /// The link code the linking page showed. Works once.
    public var code: Secret

    public init(code: Secret) { self.code = code }
}

// MARK: - Other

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
