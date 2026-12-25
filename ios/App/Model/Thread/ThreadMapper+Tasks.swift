import Foundation
import NanodeProto
import NanodeSync

// The background tasks of a thread, and a turn that waits for them.

nonisolated extension ThreadMapper {
    /// How long a message from the agent must have been complete before the
    /// turn reads as waiting: text and the tool call after it come in one
    /// answer, a moment apart, and the status must not flicker between them.
    static let settleTime: TimeInterval = 1
    /// How long a task the turn waits for must print nothing before the
    /// thread says so.
    static let quietAfter: TimeInterval = 60

    /// A turn waiting for background tasks.
    struct TurnWait: Equatable {
        /// The running tasks with `notify`, oldest first.
        var tasks: [BackgroundTask]
        /// From when the thread says so (see ``settleTime``).
        var from: Date
    }

    /// Whether the open turn only waits for tasks (handoff, section 2.1): a
    /// turn is open, no item is open, a running task has `notify`, and the
    /// newest thing in the turn is a completed message from the agent.
    /// After anything else (a tool's result, an input taken into the turn,
    /// a task the agent is told about ending) the model is about to run
    /// again, which is "Working". A pending approval is the caller's: it
    /// comes first.
    static func turnWait(_ input: ThreadInputs) -> TurnWait? {
        let timeline = input.timeline
        guard let turn = timeline.openTurn, timeline.openItems.isEmpty else { return nil }
        let awaited = input.tasks.filter { $0.isRunning && $0.info.notify }.sorted(by: startedFirst)
        guard !awaited.isEmpty else { return nil }
        for entry in timeline.entries.reversed() {
            guard entry.seq > turn.seq else { return nil }
            switch entry.kind {
            case .item(let item):
                guard case .agentMessage = item.item.detail, item.state == .completed,
                    let completed = item.completedAt
                else { return nil }
                return TurnWait(tasks: awaited, from: completed.date.addingTimeInterval(settleTime))
            case .userMessage(_, let fate), .trigger(_, let fate):
                // Waiting for the agent, or dropped: the model has not run on it.
                switch fate {
                case .queued, .cancelled: continue
                case .startedTurn, .consumed: return nil
                }
            case .taskEnded(let ended, let started):
                // A task the agent is not told about does not wake it.
                let notifies = started?.notify ?? input.tasks.first { $0.id == ended.taskID }?.info.notify ?? true
                if notifies { return nil }
            default:
                continue
            }
        }
        return nil
    }

    private static func startedFirst(_ a: BackgroundTask, _ b: BackgroundTask) -> Bool {
        a.info.startedAt == b.info.startedAt ? a.id < b.id : a.info.startedAt < b.info.startedAt
    }

    static func waitingStatus(_ wait: TurnWait, input: ThreadInputs, since: Date?, now: Date) -> ThreadStatusState {
        let first = wait.tasks[0]
        let text: String
        if wait.tasks.count > 1 {
            text = "Waiting for \(wait.tasks.count) tasks"
        } else {
            text = first.info.title.isEmpty ? "Waiting for a task" : "Waiting for \(first.info.title.cut(28))"
        }
        return ThreadStatusState(
            tone: .agent, mark: .wait, text: text, since: since,
            line: waitingLine(first, sample: input.taskSamples[first.id], now: now), taskID: first.id)
    }

    /// The status's second line: what the task last printed, else that it
    /// has printed nothing, else, past a minute, how long it has been quiet.
    private static func waitingLine(_ task: BackgroundTask, sample: TaskSample?, now: Date) -> StatusLine? {
        if let line = sample?.lastLine { return .output(line) }
        if task.info.outputBytes == 0 { return .note("No output yet") }
        guard let quiet = sample?.quietSince else { return nil }
        let seconds = now.timeIntervalSince(quiet)
        guard seconds >= quietAfter else { return nil }
        let minutes = Int(seconds / 60)
        return .note("Quiet for " + (minutes < 60 ? "\(minutes)m" : "\(minutes / 60)h"))
    }

    /// When the thread screen changes with nothing new arriving: the moment
    /// a turn starts to read as waiting, or the next step of a "Quiet for"
    /// line. Nil when nothing on it waits on the clock. Clocks counted from
    /// a `since` are the views' own.
    static func nextChange(_ input: ThreadInputs, now: Date) -> Date? {
        guard pendingApproval(input) == nil, let wait = turnWait(input) else { return nil }
        if now < wait.from { return wait.from }
        let first = wait.tasks[0]
        guard let sample = input.taskSamples[first.id], sample.lastLine == nil, first.info.outputBytes > 0,
            let quiet = sample.quietSince
        else { return nil }
        let elapsed = now.timeIntervalSince(quiet)
        let step: TimeInterval = elapsed < 3600 ? 60 : 3600
        return quiet.addingTimeInterval(max(quietAfter, ((elapsed / step).rounded(.down) + 1) * step))
    }

    /// The thread's tasks: running oldest first, ended newest first.
    static func tasks(_ input: ThreadInputs) -> TasksState {
        // The routes answer only an active thread and never wake one: the
        // tasks of a thread that is not active are frozen with its machine.
        let reach: TaskReach =
            input.thread?.state != .active
            ? .asleep : (input.connection == .offline ? .offline : .live)
        // A paused machine keeps its tasks frozen. One that was shut down
        // took them with it: they are reported lost when the thread next
        // wakes, and until then nothing of it is shown as running.
        let machineGone = input.thread?.state.summary == .cold
        let running = machineGone ? [] : input.tasks.filter(\.isRunning).sorted(by: startedFirst)
        let ended = input.tasks.filter { !$0.isRunning }.sorted { a, b in
            let (endA, endB) = (a.info.endedAt ?? a.info.startedAt, b.info.endedAt ?? b.info.startedAt)
            return endA == endB ? a.id > b.id : endA > endB
        }
        return TasksState(
            running: running.map { taskRow($0, sample: input.taskSamples[$0.id]) },
            ended: ended.map { taskRow($0, sample: nil) },
            reach: reach)
    }

    private static func taskRow(_ task: BackgroundTask, sample: TaskSample?) -> TaskRowState {
        let status = taskStatus(task.info.state, exitCode: task.info.exitCode, stoppedBy: task.stoppedBy)
        var row = TaskRowState(
            id: task.id, title: task.info.title, command: task.info.command, status: status,
            notifies: task.info.notify, startedAt: task.info.startedAt.date,
            durationText: task.durationMs.flatMap { taskDurationText($0, status: status) },
            outputBytes: task.info.outputBytes)
        if task.isRunning, let sample {
            row.activity = sample.activity
            row.lastLine = sample.lastLine
            row.lastOutputAt = sample.lastOutputAt
        }
        return row
    }

    /// How a task stands, from its state (a report, an output read) or its
    /// end (`task.ended`). Who stopped it is said only by `task.ended`.
    static func taskStatus(_ state: TaskState, exitCode: Int?, stoppedBy: TaskStoppedBy?) -> TaskStatus {
        switch state {
        case .running: return .running
        case .exited: return exitCode == 0 ? .finished : .failed(exitCode: exitCode)
        case .stopped:
            switch stoppedBy {
            case .some(.user): return .stopped(by: .user)
            case .some(.agent): return .stopped(by: .agent)
            default: return .stopped(by: nil)
            }
        case .timedOut: return .timedOut
        case .lost: return .lost
        // A state this build does not know: over, and how is not known.
        default: return .stopped(by: nil)
        }
    }

    /// How long an ended task ran. Nil while it runs, and for a task lost
    /// with its machine, whose clock went with it.
    static func taskDurationText(_ ms: Int64, status: TaskStatus) -> String? {
        if status == .running || status == .lost { return nil }
        return Formats.taskDuration(ms)
    }
}
