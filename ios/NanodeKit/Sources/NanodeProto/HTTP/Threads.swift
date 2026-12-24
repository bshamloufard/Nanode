import Foundation

// Threads, their messages and events. Every file of this folder holds request
// and response bodies of the client HTTP API (client-protocol.md, HTTP API;
// nanode-proto's client/http.rs). Query strings have structs too, with
// `queryItems` for building a URL.

/// The largest message `text`, in UTF-8 bytes (413 `payload_too_large`).
public let maxMessageTextBytes = 128 * 1024

/// Default `limit` of `GET …/events`.
public let eventsPageDefault = 500

/// Largest `limit` of `GET …/events`.
public let eventsPageMax = 2000

/// More missing events than this and the server sends `resync` instead of replaying.
public let maxReplayEvents: Int64 = 2000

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
