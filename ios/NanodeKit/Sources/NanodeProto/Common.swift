// Types shared by more than one message: thread states, turn status,
// approval kinds and decisions, message modes, background tasks, the error
// body, usage (a port of nanode-proto's common.rs).

// MARK: - Enumerated fields

/// A thread's lifecycle state (data-model.md, Thread lifecycle).
public struct ThreadState: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// Only the capsule exists.
    public static let cold: Self = "cold"
    /// Sandbox being created or resumed; inputs wait.
    public static let waking: Self = "waking"
    /// Running, daemon connected.
    public static let active: Self = "active"
    /// The final capsule is being written, then the VM is paused.
    public static let pausing: Self = "pausing"
    /// Paused; disk only.
    public static let warm: Self = "warm"
    /// The latest capsule is verified, then the VM is destroyed.
    public static let archiving: Self = "archiving"
    /// A transition failed more times than allowed.
    public static let failed: Self = "failed"
    /// The thread is being removed; a client hides it.
    public static let deleting: Self = "deleting"

    public static let known: [Self] = [.cold, .waking, .active, .pausing, .warm, .archiving, .failed, .deleting]

    /// Its machine is paused or gone, and stays so until it is asked for.
    public var isAsleep: Bool { [.warm, .archiving, .cold].contains(self) }

    /// The same, or it is about to be paused.
    public var isAsleepOrPausing: Bool { isAsleep || self == .pausing }

    /// The plan's three states; `nil` for `deleting` (hidden) and for a
    /// state this build does not know (shown as the last one the client
    /// understood).
    public var summary: ThreadSummaryState? {
        switch self {
        case .waking, .active, .pausing: .active
        case .warm, .archiving: .warm
        case .cold, .failed: .cold
        default: nil
        }
    }
}

/// The plan's three states, which a client may show instead of the full
/// lifecycle (client-protocol.md, `Thread`).
public enum ThreadSummaryState: Sendable, Hashable {
    /// `waking`, `active`, `pausing`.
    case active
    /// `warm`, `archiving`.
    case warm
    /// `cold`, `failed`.
    case cold
}

/// Why a thread changed state (`thread.state.reason`). An open list.
/// What runs a thread's agent (decision 0032).
public struct Harness: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// Pi, driven by the daemon; every thread before decision 0032.
    public static let pi: Self = "pi"
    /// The unmodified Claude Code, on the user's Claude plan, then their API key.
    public static let claudeCode: Self = "claude_code"

    public static let known: [Self] = [.pi, .claudeCode]
}

public struct ThreadStateReason: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let userMessage: Self = "user_message"
    public static let pendingInput: Self = "pending_input"
    public static let idle: Self = "idle"
    public static let aged: Self = "aged"
    public static let trigger: Self = "trigger"
    public static let capacity: Self = "capacity"
    public static let capsuleStale: Self = "capsule_stale"
    /// Shut down early: the provider was full and another of the user's
    /// threads was waiting for a machine.
    public static let makeRoom: Self = "make_room"
    /// Listed in events.md; not in nanode-proto's enum.
    public static let capsuleIncomplete: Self = "capsule_incomplete"
    /// The user paused it (`POST …/pause`).
    public static let userPause: Self = "user_pause"
    /// The user started it to watch it (`POST …/wake`).
    public static let userWake: Self = "user_wake"
    public static let deleted: Self = "deleted"
    public static let error: Self = "error"

    public static let known: [Self] = [
        .userMessage, .pendingInput, .idle, .aged, .trigger, .capacity, .capsuleStale, .makeRoom,
        .capsuleIncomplete, .userPause, .userWake, .deleted, .error,
    ]
}

/// How a turn ended (`turn.completed.status`).
public struct TurnStatus: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let completed: Self = "completed"
    public static let aborted: Self = "aborted"
    public static let failed: Self = "failed"

    public static let known: [Self] = [.completed, .aborted, .failed]
}

/// The cause of an abort (`turn.completed.aborted_by`).
public struct AbortReason: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let user: Self = "user"
    public static let maxTurn: Self = "max_turn"
    public static let noEvents: Self = "no_events"
    public static let offline: Self = "offline"

    public static let known: [Self] = [.user, .maxTurn, .noEvents, .offline]
}

/// Why inputs were dropped (`input.cancelled.reason`).
public struct CancelReason: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let user: Self = "user"
    public static let maxTurn: Self = "max_turn"
    public static let noEvents: Self = "no_events"
    public static let offline: Self = "offline"
    public static let turnClosed: Self = "turn_closed"
    public static let refused: Self = "refused"

    public static let known: [Self] = [.user, .maxTurn, .noEvents, .offline, .turnClosed, .refused]

    /// The cancel reason for inputs dropped by an abort with `reason`.
    public init(_ reason: AbortReason) { self.init(rawValue: reason.rawValue) }
}

/// How a message enters a running turn (events.md, `mode`).
public struct MessageMode: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// Waits until the agent would otherwise stop, then joins the same turn.
    /// The default.
    public static let queue: Self = "queue"
    /// Joins the running turn at the next point the harness can accept it.
    public static let steer: Self = "steer"

    public static let known: [Self] = [.queue, .steer]
}

/// What an approval is for.
public struct ApprovalKind: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// A push to the default branch; `details` is `{repo, ref, old_sha, new_sha}`.
    /// The one kind the control plane enforces.
    public static let pushDefaultBranch: Self = "push_default_branch"
    public static let deploy: Self = "deploy"
    public static let spend: Self = "spend"
    public static let other: Self = "other"

    public static let known: [Self] = [.pushDefaultBranch, .deploy, .spend, .other]
}

/// The outcome of an approval. A client may only send `approved` or `denied`.
public struct ApprovalDecision: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let approved: Self = "approved"
    public static let denied: Self = "denied"
    public static let cancelled: Self = "cancelled"

    public static let known: [Self] = [.approved, .denied, .cancelled]
}

/// Who resolved an approval (`approval.resolved.by`).
public struct ResolvedBy: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let user: Self = "user"
    public static let timeout: Self = "timeout"
    public static let policy: Self = "policy"
    public static let daemon: Self = "daemon"
    public static let turnClosed: Self = "turn_closed"

    public static let known: [Self] = [.user, .timeout, .policy, .daemon, .turnClosed]
}

/// What an artifact is.
public struct ArtifactKind: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let video: Self = "video"
    public static let screenshot: Self = "screenshot"
    public static let file: Self = "file"
    public static let diff: Self = "diff"
    public static let pullRequest: Self = "pull_request"
    public static let preview: Self = "preview"

    public static let known: [Self] = [.video, .screenshot, .file, .diff, .pullRequest, .preview]
}

/// Who a terminal belongs to.
public struct TerminalOwner: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let agent: Self = "agent"
    public static let user: Self = "user"

    public static let known: [Self] = [.agent, .user]
}

/// Who holds the desktop's mouse and keyboard.
public struct ControlHolder: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let agent: Self = "agent"
    public static let user: Self = "user"

    public static let known: [Self] = [.agent, .user]
}

/// What a streamed delta extends.
public struct DeltaKind: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// The text of an `agent_message` item.
    public static let text: Self = "text"
    /// The text of a `reasoning` item.
    public static let reasoning: Self = "reasoning"
    /// The output of a `tool_call` item.
    public static let toolOutput: Self = "tool_output"

    public static let known: [Self] = [.text, .reasoning, .toolOutput]
}

/// Where a repository lives. Only GitHub for now.
public struct RepoProvider: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let github: Self = "github"

    public static let known: [Self] = [.github]
}

/// A background task's state (`TaskInfo.state`).
public struct TaskState: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// Its process is running.
    public static let running: Self = "running"
    /// Its process exited by itself; `exit_code` says how.
    public static let exited: Self = "exited"
    /// The agent or the user stopped it.
    public static let stopped: Self = "stopped"
    /// It ran past its time limit and was stopped.
    public static let timedOut: Self = "timed_out"
    /// Its machine went away (the thread was restored on a new one), and its
    /// output with it.
    public static let lost: Self = "lost"

    public static let known: [Self] = [.running, .exited, .stopped, .timedOut, .lost]
}

/// The id of the terminal the agent's shell commands run in.
public let agentTerminalID = "agent"

// MARK: - Shared structures

/// A thread's repository: `repo` in `POST /v1/threads`, `Thread` and
/// `thread.created`.
public struct RepoRef: Codable, Hashable, Sendable {
    /// Always `github` for now.
    public var provider: RepoProvider
    public var owner: String
    public var name: String
    /// The branch work starts from. Optional when creating a thread; always
    /// present on what the control plane sends back.
    public var baseBranch: String?

    public init(provider: RepoProvider = .github, owner: String, name: String, baseBranch: String? = nil) {
        self.provider = provider
        self.owner = owner
        self.name = name
        self.baseBranch = baseBranch
    }

    /// `owner/name`.
    public var fullName: String { "\(owner)/\(name)" }

    enum CodingKeys: String, CodingKey {
        case provider, owner, name
        case baseBranch = "base_branch"
    }
}

/// An open terminal, as `caught_up` lists it and `terminal.opened` carries it.
public struct TerminalInfo: Codable, Hashable, Sendable {
    public var terminalID: String
    public var title: String
    public var owner: TerminalOwner
    public var cols: Int
    public var rows: Int

    public init(terminalID: String, title: String, owner: TerminalOwner, cols: Int, rows: Int) {
        self.terminalID = terminalID
        self.title = title
        self.owner = owner
        self.cols = cols
        self.rows = rows
    }

    enum CodingKeys: String, CodingKey {
        case terminalID = "terminal_id"
        case title, owner, cols, rows
    }
}

/// A background task: a process the daemon runs beside the agent (a test
/// run, a build, a dev server), as `caught_up.tasks` and the task routes
/// list it.
public struct TaskInfo: Codable, Hashable, Sendable, Identifiable {
    /// Opaque, unique in the thread.
    public var taskID: String
    /// What the UI shows.
    public var title: String
    /// The shell command it runs.
    public var command: String
    /// Running, or how it ended.
    public var state: TaskState
    /// Its process's exit code, when it exited.
    public var exitCode: Int?
    /// Whether the agent is told when it ends, and a run waits for it.
    public var notify: Bool
    public var startedAt: Timestamp
    public var endedAt: Timestamp?
    /// The size of its output so far, in bytes. Not streamed: it changes
    /// only when the list is read again.
    public var outputBytes: Int64

    public init(
        taskID: String, title: String, command: String, state: TaskState, exitCode: Int? = nil, notify: Bool,
        startedAt: Timestamp, endedAt: Timestamp? = nil, outputBytes: Int64 = 0
    ) {
        self.taskID = taskID
        self.title = title
        self.command = command
        self.state = state
        self.exitCode = exitCode
        self.notify = notify
        self.startedAt = startedAt
        self.endedAt = endedAt
        self.outputBytes = outputBytes
    }

    public var id: String { taskID }

    enum CodingKeys: String, CodingKey {
        case taskID = "task_id"
        case title, command, state
        case exitCode = "exit_code"
        case notify
        case startedAt = "started_at"
        case endedAt = "ended_at"
        case outputBytes = "output_bytes"
    }
}

/// The desktop's state, as `caught_up` carries it.
public struct DesktopInfo: Codable, Hashable, Sendable {
    public var running: Bool
    public var control: ControlHolder

    public init(running: Bool, control: ControlHolder) {
        self.running = running
        self.control = control
    }
}

/// An error: `{code, message}`. The body of every API error (inside
/// ``ErrorResponse``) and `turn.completed.error`.
public struct ErrorInfo: Codable, Hashable, Sendable {
    /// Stable and machine-readable.
    public var code: ErrorCode
    /// For people.
    public var message: String

    public init(code: ErrorCode, message: String) {
        self.code = code
        self.message = message
    }
}

/// A turn's usage as the control plane computed it (`turn.completed.usage`).
public struct TurnUsage: Codable, Hashable, Sendable {
    public var inputTokens: Int64
    public var outputTokens: Int64
    public var cacheReadTokens: Int64
    public var cacheWriteTokens: Int64
    public var modelCalls: Int64
    /// Micro-dollars.
    public var modelCostUSDMicros: Int64

    public init(
        inputTokens: Int64 = 0, outputTokens: Int64 = 0, cacheReadTokens: Int64 = 0, cacheWriteTokens: Int64 = 0,
        modelCalls: Int64 = 0, modelCostUSDMicros: Int64 = 0
    ) {
        self.inputTokens = inputTokens
        self.outputTokens = outputTokens
        self.cacheReadTokens = cacheReadTokens
        self.cacheWriteTokens = cacheWriteTokens
        self.modelCalls = modelCalls
        self.modelCostUSDMicros = modelCostUSDMicros
    }

    enum CodingKeys: String, CodingKey {
        case inputTokens = "input_tokens"
        case outputTokens = "output_tokens"
        case cacheReadTokens = "cache_read_tokens"
        case cacheWriteTokens = "cache_write_tokens"
        case modelCalls = "model_calls"
        case modelCostUSDMicros = "model_cost_usd_micros"
    }
}

/// A turn's usage as the harness counted it (`turn.completed.harness_usage`).
public struct HarnessUsage: Codable, Hashable, Sendable {
    public var inputTokens: Int64
    public var outputTokens: Int64
    public var cacheReadTokens: Int64
    public var cacheWriteTokens: Int64
    public var modelCalls: Int64

    public init(
        inputTokens: Int64 = 0, outputTokens: Int64 = 0, cacheReadTokens: Int64 = 0, cacheWriteTokens: Int64 = 0,
        modelCalls: Int64 = 0
    ) {
        self.inputTokens = inputTokens
        self.outputTokens = outputTokens
        self.cacheReadTokens = cacheReadTokens
        self.cacheWriteTokens = cacheWriteTokens
        self.modelCalls = modelCalls
    }

    enum CodingKeys: String, CodingKey {
        case inputTokens = "input_tokens"
        case outputTokens = "output_tokens"
        case cacheReadTokens = "cache_read_tokens"
        case cacheWriteTokens = "cache_write_tokens"
        case modelCalls = "model_calls"
    }
}

/// A thread's or a user's usage (client-protocol.md, `Usage`).
public struct Usage: Codable, Hashable, Sendable {
    public var inputTokens: Int64
    public var outputTokens: Int64
    public var cacheReadTokens: Int64
    public var cacheWriteTokens: Int64
    public var modelCalls: Int64
    /// Micro-dollars.
    public var modelCostUSDMicros: Int64
    /// Seconds of sandbox compute.
    public var sandboxSecs: Int64
    /// Micro-dollars.
    public var sandboxCostUSDMicros: Int64
    /// Bytes the thread holds in storage now.
    public var storedBytes: Int64

    public init(
        inputTokens: Int64 = 0, outputTokens: Int64 = 0, cacheReadTokens: Int64 = 0, cacheWriteTokens: Int64 = 0,
        modelCalls: Int64 = 0, modelCostUSDMicros: Int64 = 0, sandboxSecs: Int64 = 0,
        sandboxCostUSDMicros: Int64 = 0, storedBytes: Int64 = 0
    ) {
        self.inputTokens = inputTokens
        self.outputTokens = outputTokens
        self.cacheReadTokens = cacheReadTokens
        self.cacheWriteTokens = cacheWriteTokens
        self.modelCalls = modelCalls
        self.modelCostUSDMicros = modelCostUSDMicros
        self.sandboxSecs = sandboxSecs
        self.sandboxCostUSDMicros = sandboxCostUSDMicros
        self.storedBytes = storedBytes
    }

    enum CodingKeys: String, CodingKey {
        case inputTokens = "input_tokens"
        case outputTokens = "output_tokens"
        case cacheReadTokens = "cache_read_tokens"
        case cacheWriteTokens = "cache_write_tokens"
        case modelCalls = "model_calls"
        case modelCostUSDMicros = "model_cost_usd_micros"
        case sandboxSecs = "sandbox_secs"
        case sandboxCostUSDMicros = "sandbox_cost_usd_micros"
        case storedBytes = "stored_bytes"
    }
}
