import Foundation

// The agent's work as the log gives it: what it thought and did between
// two things it said. These are facts only. The words made of them
// (`StepWords`, `WorkStory`) are read by the row that shows them, so a
// stretch of work nobody is looking at costs nothing to hold.

/// A stretch of work: one row of the timeline. It holds what is over; the
/// thing being done now is the thread's status (`ThreadStatusState.doing`),
/// so this changes once a step and not with every word that streams.
nonisolated struct WorkState: Identifiable, Sendable, Equatable {
    /// The id of its first part, so the row stays itself as it grows.
    var id: String
    /// In the order they began.
    var parts: [WorkPart]
    /// The agent is in it now: more may come.
    var isLive = false

    /// The calls among its parts.
    var steps: [StepState] {
        parts.compactMap { if case .step(let step) = $0 { step } else { nil } }
    }
}

/// A thought or a call.
nonisolated enum WorkPart: Identifiable, Sendable, Equatable {
    case thought(ThoughtState)
    case step(StepState)

    var id: String {
        switch self {
        case .thought(let thought): thought.id
        case .step(let step): step.id
        }
    }

    /// It is still going on.
    var isOpen: Bool {
        switch self {
        case .thought(let thought): thought.streaming
        case .step(let step): step.status == .running
        }
    }
}

/// The agent's reasoning summary.
nonisolated struct ThoughtState: Identifiable, Sendable, Equatable {
    var id: String
    var text: String
    var streaming: Bool
    /// How long it thought, once it is done and that is known.
    var durationMs: Int64?
}

/// One call of a tool.
nonisolated struct StepState: Identifiable, Sendable, Equatable {
    var id: String
    var action: StepAction
    var status: StepStatus
    /// What it answered; while it runs, what it has printed so far.
    var output: String? = nil
    /// The output was cut in its middle.
    var outputTruncated = false
    var durationMs: Int64? = nil
    var exitCode: Int? = nil
    /// The terminal the command ran in.
    var terminalID: String? = nil
    /// The background task this step started.
    var taskID: String? = nil
}

nonisolated enum StepStatus: Sendable, Hashable {
    case running
    case ok
    case error
    case interrupted
}

/// What a call asked for, in the app's own terms. The harnesses name
/// their tools differently (`read`, `Read`); past this, nothing knows.
nonisolated enum StepAction: Sendable, Equatable {
    /// `note` is what the agent said the command does, when it said so.
    case shell(command: String, note: String?)
    /// A background task, and what the agent does with one.
    case startTask(title: String?, command: String)
    case readTask(title: String?)
    case stopTask(title: String?)

    case read(path: String)
    case list(path: String)
    /// Text looked for inside files.
    case search(pattern: String, path: String?)
    /// Files looked for by name.
    case find(pattern: String)
    case edit(path: String, changes: [TextChange])
    case write(path: String, text: String)

    case openPage(url: String)
    case page(PageAct)
    case screen(ScreenAct)
    case record(starts: Bool, title: String?)

    case fetch(url: String)
    case searchWeb(query: String)

    case updatePlan
    /// A command kept, so that the machine can be set up the same way again.
    case saveSetup(command: String?)
    case pullRequest(title: String?)
    case ask(summary: String?)
    case startThread(title: String?)
    /// A tool this build has no words for: its title, and its input as text.
    case other(title: String, input: String?)
}

/// What the agent does on a page, besides opening one.
nonisolated enum PageAct: Sendable, Hashable {
    case click(String?)
    case type(String?)
    case press(String?)
    case read, script, screenshot, close
}

/// What the agent does on the machine's screen.
nonisolated enum ScreenAct: Sendable, Hashable {
    case look, click, move, scroll, drag, type, read
    case press(String?)
}

/// A piece of a file before and after an edit.
nonisolated struct TextChange: Sendable, Hashable {
    var old: String
    var new: String
}
