import Foundation

/// One open thread: the header, the timeline and the composer.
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
    /// What the thread is doing, under its title; nil leaves the line to
    /// the machine's power.
    var status: ThreadStatusState?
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
    /// What a link from the Live Activity opened the thread for.
    var arrival: ThreadArrival? = nil
}

nonisolated enum ThreadArrival: Sendable, Equatable {
    /// To answer: the composer, with the keyboard.
    case writing
    /// For something the agent linked to: asked about, as on its card.
    case link(URL)
}

nonisolated extension ThreadScreenState {
    /// The stretch of work a thought or a call is in, with the one that is
    /// still going on at its end: what the step sheet pages through.
    func work(telling partID: String) -> WorkState? {
        var current: WorkPart?
        if case .part(let part)? = status?.doing { current = part }
        for entry in entries.reversed() {
            switch entry {
            case .work(var work):
                if work.isLive, let part = current {
                    work.parts.append(part)
                    current = nil
                }
                if work.parts.contains(where: { $0.id == partID }) { return work }
            case .landmark(let landmark):
                if let step = landmark.step, step.id == partID { return WorkState(id: step.id, parts: [.step(step)]) }
            default: continue
            }
        }
        // The first thing of a stretch, with nothing over yet.
        if let current, current.id == partID { return WorkState(id: current.id, parts: [current], isLive: true) }
        return nil
    }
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

/// What the thread is doing. The header says it in a line under the
/// title; while the thread is under way, the timeline's last row says it
/// in full, with the clock and what a task waited for last printed.
nonisolated struct ThreadStatusState: Sendable, Equatable {
    /// Whose turn it is, taken as the thread's.
    var tone: Tone
    /// What the thread is doing, drawn as a `StatusMark`.
    var mark: StatusMarkState
    /// Helpers (subagents) running now.
    var helpers: Int = 0
    /// "Working", "Running 2 helpers", "Needs your decision", "Starting…",
    /// "Waiting for a machine", "Done", "Failed", "Paused", "Shut down".
    var text: String
    /// When set, the live row shows a running clock counted from this
    /// moment, so the model does not have to tick every second.
    var since: Date?
    /// A second, quieter line: what the thing waited for last said.
    var line: StatusLine? = nil
    /// The task the words name; a tap on them opens its output.
    var taskID: String? = nil
    /// What the open turn is doing, where there is something to follow.
    var doing: ThreadDoing? = nil

    /// Something is happening that will end by itself: the thread is
    /// starting, thinking, working or waiting, not resting, asking or done.
    var isUnderWay: Bool { mark.isWork }

    /// The same for the header: what kind of work it is.
    var kind: String {
        switch mark {
        case .think: "Thinking"
        case .read: "Reading"
        case .write: doing == .speaking ? "Writing" : "Making changes"
        case .look: "Looking at the page"
        case .test: "Testing"
        case .work: "Running a script"
        case .ship: "Shipping"
        case .rest, .sleep, .boot, .help, .wait, .ask, .done, .fail, .stop, .offline: text
        }
    }
}

/// What the agent is doing this moment.
nonisolated enum ThreadDoing: Sendable, Equatable {
    /// Thinking, or in a call: the timeline's last row names it, and a tap
    /// on that opens it.
    case part(WorkPart)
    /// Writing to the user: its words are the timeline's to show.
    case speaking
}

nonisolated enum StatusLine: Sendable, Hashable {
    /// A line of a process's output: monospaced.
    case output(String)
    /// The app's own words ("No output yet", "Quiet for 3m").
    case note(String)
}

/// How a message joins an open turn.
nonisolated enum SendMode: Sendable, Hashable {
    /// The default: delivered when the agent would otherwise stop.
    case queue
    /// Delivered at the next point the agent can take it.
    case steer
}
