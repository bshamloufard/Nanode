import Foundation

// Background work as the screens see it: the tasks a thread's machine
// runs beside the agent, the subagents of one fan-out, and the threads an
// agent started. The rules that build these are in
// `docs/specs/ios-e-background-work.md`.

// MARK: - Tasks

/// How a task stands. `lost` and `timedOut` are not the command failing:
/// the machine went away, or the task ran past its limit.
nonisolated enum TaskStatus: Sendable, Hashable {
    case running
    /// It exited with code 0.
    case finished
    case failed(exitCode: Int?)
    case stopped(by: TaskStopper?)
    case timedOut
    case lost

    var isRunning: Bool { self == .running }
}

nonisolated enum TaskStopper: Sendable, Hashable {
    case user
    case agent
}

/// One background task: a chip in the dock while it runs, a row of the
/// Tasks sheet, the heading of its output page.
nonisolated struct TaskRowState: Identifiable, Sendable, Equatable {
    var id: String
    var title: String
    /// The command line, shown monospaced.
    var command: String
    var status: TaskStatus
    /// The agent is told when it ends, so a turn may be waiting on it.
    var notifies: Bool
    var startedAt: Date
    /// "5.0s", "3m 43s": how long it ran, once it has ended.
    var durationText: String?
    /// The size of its log, as last heard.
    var outputBytes: Int64

    // What is known only while it runs and someone is looking.

    /// The last samples of how much it wrote, oldest first, each 0...1.
    /// Empty before the first sample; all zero while it is quiet.
    var activity: [Double] = []
    /// The last line it printed, without escape codes.
    var lastLine: String?
    /// When it last printed anything, once that is known.
    var lastOutputAt: Date?
}

/// Whether a thread's tasks can be reached now.
nonisolated enum TaskReach: Sendable, Hashable {
    case live
    /// The machine is paused: its tasks are frozen with it, and their
    /// output and Stop wait for it to wake.
    case asleep
    case offline
}

/// A thread's tasks: the dock shows `running`, the Tasks sheet both.
nonisolated struct TasksState: Sendable, Equatable {
    /// Oldest first, so a new chip arrives at the end of the dock.
    var running: [TaskRowState] = []
    /// Newest first.
    var ended: [TaskRowState] = []
    var reach: TaskReach = .live

    static let none = TasksState()

    var isEmpty: Bool { running.isEmpty && ended.isEmpty }

    func task(_ id: String) -> TaskRowState? {
        running.first { $0.id == id } ?? ended.first { $0.id == id }
    }
}

/// A line of the timeline where a task ended, or started with no step of
/// its own to say so.
nonisolated struct TaskMomentState: Identifiable, Sendable, Equatable {
    enum Kind: Sendable, Hashable {
        case started
        case ended(TaskStatus)
    }

    var id: String
    var taskID: String
    var title: String
    var kind: Kind
    /// "5.0s", when it ended and that is known.
    var durationText: String?
}

/// What the Tasks sheet opens on.
nonisolated enum TasksRoute: Sendable, Hashable, Identifiable {
    case list
    case output(taskID: String)

    var id: String {
        switch self {
        case .list: "list"
        case .output(let taskID): "output:\(taskID)"
        }
    }
}

/// One read of a task's log.
nonisolated struct TaskOutputPage: Sendable, Equatable {
    var text: String
    /// Where `text` starts and where the next read starts, in bytes.
    var offset: Int64
    var nextOffset: Int64
    var totalBytes: Int64
    var status: TaskStatus
}

/// Why a task's output or its Stop cannot be had.
nonisolated enum TaskProblem: Error, Sendable, Hashable {
    /// 409 `thread_not_active`: the machine is paused. Nothing is asked
    /// of a thread known to be asleep.
    case asleep
    /// 404 `not_found`: the machine no longer knows the task.
    case gone
    /// 503: the machine did not answer in time. Worth another try.
    case unavailable
    case offline
    case other(String)

    var text: String {
        switch self {
        case .asleep: "The machine is paused. Its tasks are frozen with it and carry on when it wakes."
        case .gone: "The machine no longer has this task's output."
        case .unavailable: "The machine did not answer in time. Try again."
        case .offline: "Can't reach the server."
        case .other(let message): message
        }
    }
}

/// What the Tasks sheet can ask for. Output is read by the page that
/// shows it and kept nowhere else.
struct TaskActions {
    /// With no offset, the last `limit` bytes.
    var read: @MainActor (_ threadID: String, _ taskID: String, _ offset: Int64?, _ limit: Int) async
        -> Result<TaskOutputPage, TaskProblem>
    /// Stop a task. Safe to repeat. Nil when it was taken.
    var stop: @MainActor (_ threadID: String, _ taskID: String) async -> TaskProblem?
    /// The thread's running tasks are on screen (true) or no longer are
    /// (false): the model samples them only while they are.
    var watch: @MainActor (_ threadID: String, _ watching: Bool) -> Void

    static let none = TaskActions(
        read: { _, _, _, _ in .failure(.unavailable) }, stop: { _, _ in .unavailable }, watch: { _, _ in })
}

// MARK: Wording

// How a task's state is said. One place, so the dock, the sheet, the
// output page and the timeline use the same words.

nonisolated extension TaskStatus {
    /// "Finished", "Failed · exit 1", "You stopped it": the state by itself.
    var words: String {
        switch self {
        case .running: "Running"
        case .finished: "Finished"
        case .failed(let code): code.map { "Failed · exit \($0)" } ?? "Failed"
        case .stopped(.user): "You stopped it"
        case .stopped(.agent): "The agent stopped it"
        case .stopped(nil): "Stopped"
        case .timedOut: "Ran out of time"
        case .lost: "Lost with its machine"
        }
    }
}

nonisolated extension TaskRowState {
    /// The state and how long it ran: "Finished · 5.0s". A running task's
    /// clock is drawn by the view, from `startedAt`.
    var statusText: String {
        [status.words, status.isRunning ? nil : durationText].compactMap { $0 }.joined(separator: " · ")
    }
}

nonisolated extension TaskMomentState {
    /// "pnpm test finished · 5.0s", "You stopped dev server · 3.2s".
    var text: String {
        let name = title.cut(60)
        let line: String = switch kind {
        case .started: "Started \(name)"
        case .ended(.running): name
        case .ended(.finished): "\(name) finished"
        case .ended(.failed(let code)): code.map { "\(name) failed · exit \($0)" } ?? "\(name) failed"
        case .ended(.stopped(.user)): "You stopped \(name)"
        case .ended(.stopped(.agent)): "The agent stopped \(name)"
        case .ended(.stopped(nil)): "\(name) was stopped"
        case .ended(.timedOut): "\(name) ran out of time"
        case .ended(.lost): "\(name) was lost with its machine"
        }
        return [line, durationText].compactMap { $0 }.joined(separator: " · ")
    }
}

nonisolated extension String {
    /// At most `limit` characters, the last an ellipsis when it was cut.
    func cut(_ limit: Int) -> String {
        count > limit ? String(prefix(max(1, limit - 1))) + "…" : self
    }
}

// MARK: - Subagents

/// The subagents one message of the agent started: one card.
nonisolated struct AgentsState: Identifiable, Sendable, Equatable {
    var id: String
    /// In the order the agent called them. Never reordered.
    var agents: [AgentState]

    var working: Int { agents.count { $0.status == .running } }
}

/// One subagent: a row of the Agents card, and its sheet.
nonisolated struct AgentState: Identifiable, Sendable, Equatable {
    /// The id of the `run_subagent` call.
    var id: String
    var title: String
    /// It started from a copy of the thread's context.
    var forked: Bool
    var status: StepStatus
    /// What it was asked to do.
    var prompt: String?
    /// Its tool calls, in order.
    var steps: [StepState]
    /// Its last message, or why it failed, once it has ended.
    var result: String?
    var startedAt: Date?
    /// "41s", once it has ended.
    var durationText: String?
}

// MARK: - Threads an agent started

/// A thread this thread's agent started, in the parent's timeline.
nonisolated struct StartedThreadState: Identifiable, Sendable, Equatable {
    var id: String
    var threadID: String
    /// The title it was given, kept for when the thread is gone.
    var title: String
    /// The thread as the list has it now; nil once it left the list.
    var row: ThreadRowState?
    /// It left the list by being archived, not deleted.
    var archived = false
}

/// Where a thread came from: the chip under a child thread's header.
nonisolated struct ThreadOriginState: Sendable, Equatable {
    var threadID: String
    var title: String
    /// The parent's status mark, as its row has it now.
    var mark: StatusMarkState
}
