import Foundation

// Background tasks.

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
