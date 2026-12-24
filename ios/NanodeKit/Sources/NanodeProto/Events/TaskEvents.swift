// Background tasks and started threads.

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
