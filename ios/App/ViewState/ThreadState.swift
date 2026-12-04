import Foundation

/// One open thread: the header, the timeline, the status pill and the composer.
nonisolated struct ThreadScreenState: Identifiable, Sendable, Equatable {
    var id: String
    var title: String
    /// Monospaced, under the title: the repository and branch ("acme/web · fix/flake").
    var subtitle: String
    /// The ambient glow's hue.
    var tone: Tone
    /// The thread's machine: the header's machine button and the machine panel.
    var machine: MachineState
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
        case .agentDriving, .waking, .waitingForMachine: .agent
        case .userInControl: .user
        case .asleep: .idle
        case .failed: .failed
        }
    }

    /// The header dot pulses while something is happening.
    var pulsing: Bool {
        switch status {
        case .agentDriving, .waking, .waitingForMachine, .userInControl: true
        case .asleep, .failed: false
        }
    }

    var statusText: String {
        switch status {
        case .agentDriving: "Agent is driving"
        case .userInControl: "You're in control"
        case .waking: "Waking…"
        case .waitingForMachine: "Waiting for a machine"
        case .asleep: "Asleep"
        case .failed: "Failed"
        }
    }
}

nonisolated enum MachineStatus: Sendable, Hashable {
    case agentDriving
    case userInControl
    case waking
    case waitingForMachine
    case asleep
    case failed
}

/// The pill above the composer.
nonisolated struct StatusPillState: Sendable, Equatable {
    var tone: Tone
    var pulsing: Bool
    /// "Working", "Needs your decision", "Waking…", "Waiting for a machine",
    /// "Done", "Failed", "Asleep".
    var text: String
    /// When set, the pill appends a running clock (" · m:ss") counted from
    /// this moment, so the model does not have to tick every second.
    var since: Date?
    var action: StatusAction?
}

nonisolated enum StatusAction: Sendable, Hashable {
    /// Abort the open turn.
    case stop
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
