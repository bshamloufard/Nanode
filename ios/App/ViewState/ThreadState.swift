import Foundation

/// One open thread: the header, the timeline, the status pill and the composer.
nonisolated struct ThreadScreenState: Identifiable, Sendable, Equatable {
    var id: String
    var title: String
    /// Whose turn the thread is at, taken as a whole.
    var tone: Tone
    /// The thread's machine: the header's machine button and the machine panel.
    var machine: MachineState
    /// Whether the machine is on and what it costs: the line under the
    /// title, and the machine sheet it opens.
    var power: MachinePowerState
    /// The event log, oldest first.
    var entries: [TimelineEntry]
    /// The pill above the composer; nil hides it.
    var status: StatusPillState?
    /// The approval the decision sheet shows (the newest pending one).
    var pendingApproval: ApprovalState?
    /// A turn is open: the composer offers Queue and Steer and says "Steer the agent".
    var turnOpen: Bool
    var connection: ConnectionState
    var isLoadingOlder: Bool
    /// Older events exist before `entries.first`.
    var hasOlder: Bool
    /// The composer's model chip; nil hides it (no models known yet).
    var model: ThreadModelState? = nil
    /// The machine's background tasks: the dock and the Tasks sheet.
    var tasks: TasksState = .none
    /// The thread whose agent started this one, while it exists.
    var origin: ThreadOriginState? = nil
}

/// What the thread's next turn runs on, and what it may change to.
nonisolated struct ThreadModelState: Sendable, Equatable {
    /// The models the server offers, in the picker's order.
    var models: [ModelChoice]
    var current: ModelChoice
    /// Nil runs `current` at its default.
    var effort: String?
}

/// The machine a thread owns.
nonisolated struct MachineState: Sendable, Equatable {
    /// "webkit-runner", or the thread's title when the machine has no name.
    var title: String
    /// Monospaced: what the machine is ("Ubuntu 24.04 · 4 vCPU · 1280×800").
    var subtitle: String
    var status: MachineStatus
    /// One line under the status: what is happening on the machine, if known.
    var detail: String?

    /// The header dot's colour.
    var tone: Tone {
        switch status {
        case .agentDriving, .starting, .waitingForMachine: .agent
        case .userInControl: .user
        case .paused, .shutDown: .idle
        case .failed: .failed
        }
    }

    /// The header dot pulses while something is happening.
    var pulsing: Bool {
        switch status {
        case .agentDriving, .starting, .waitingForMachine, .userInControl: true
        case .paused, .shutDown, .failed: false
        }
    }

    var statusText: String {
        switch status {
        case .agentDriving: "Agent is driving"
        case .userInControl: "You're in control"
        case .starting: "Starting…"
        case .waitingForMachine: "Waiting for a machine"
        case .paused: "Paused"
        case .shutDown: "Shut down"
        case .failed: "Failed"
        }
    }
}

nonisolated enum MachineStatus: Sendable, Hashable {
    case agentDriving
    case userInControl
    case starting
    case waitingForMachine
    /// Stopped, its disk kept.
    case paused
    /// Removed; the work is saved for the next message.
    case shutDown
    case failed

    /// Not running: a message starts it again.
    var isOff: Bool { self == .paused || self == .shutDown }
}

/// The pill above the composer.
nonisolated struct StatusPillState: Sendable, Equatable {
    var tone: Tone
    var pulsing: Bool
    /// "Working", "Needs your decision", "Starting…", "Waiting for a machine",
    /// "Done", "Failed", "Paused", "Shut down".
    var text: String
    /// When set, the pill appends a running clock (" · m:ss") counted from
    /// this moment, so the model does not have to tick every second.
    var since: Date?
    var action: StatusAction?
    var mark: StatusMark = .dot
    /// A second, quieter line: what the thing waited for last said.
    var line: StatusLine? = nil
    /// The task the words name; a tap on them opens its output.
    var taskID: String? = nil
}

/// The pill's mark. The tone gives its colour; the mark says how the
/// thread is busy.
nonisolated enum StatusMark: Sendable, Hashable {
    /// A dot, pulsing while something is happening.
    case dot
    /// A dot going round a ring: the agent is waiting for something it
    /// started, and is not itself working.
    case orbit
}

nonisolated enum StatusLine: Sendable, Hashable {
    /// A line of a process's output: monospaced.
    case output(String)
    /// The app's own words ("No output yet", "Quiet for 3m").
    case note(String)
}

nonisolated enum StatusAction: Sendable, Hashable {
    /// Abort the open turn.
    case stop
    /// Abort a turn that is only waiting for a task. The task keeps
    /// running, so the button says what it does.
    case stopWaiting
    /// Open the decision sheet for `pendingApproval`.
    case review
}

/// How a message joins an open turn.
nonisolated enum SendMode: Sendable, Hashable {
    /// The default: delivered when the agent would otherwise stop.
    case queue
    /// Delivered at the next point the agent can take it.
    case steer
}
