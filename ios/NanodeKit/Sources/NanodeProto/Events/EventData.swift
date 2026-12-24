// The data of each event type but the items' and the background tasks'.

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
