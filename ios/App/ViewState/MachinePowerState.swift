import Foundation

// Whether a thread's machine is on, and so costing money, in the words
// the header, the machine sheet and the thread list share:
// Running, Pausing, Paused, Shut down (work saved). Settings says the same
// ("Pause when idle for", "Shut down when paused for").

/// Where a thread's machine is in its life.
nonisolated enum MachinePhase: Sendable, Hashable {
    /// A turn is open and the agent is at work.
    case working
    /// On and billed: idle, or waiting on the user mid-turn.
    case running
    /// The machine is coming up: a new thread's first, or one coming back
    /// from paused or shut down. One word for both: it is starting.
    case starting
    case waitingForMachine
    case pausing
    /// Stopped: only its disk is kept.
    case paused
    case shuttingDown
    /// Removed: the work is saved and comes back on a new machine.
    case shutDown
    case failed
    /// The server refused the thread's creation: there is no thread and no
    /// machine, and none is coming.
    case refused
}

/// The machine's state and cost, for the thread header and the machine sheet.
nonisolated struct MachinePowerState: Sendable, Equatable {
    var phase: MachinePhase
    /// A turn is open: the machine pauses only after it.
    var turnOpen = false
    /// When it pauses if nothing uses it first (running, no turn open).
    var pausesAt: Date?
    /// When the paused machine is shut down.
    var shutsDownAt: Date?
    /// The user's "Shut down when paused for", while it has not paused yet.
    var shutsDownAfterSecs: Int64?
    /// What the machine has cost so far ("$0.38").
    var cost: String?
    /// The repository, monospaced ("acme/web@main").
    var repo: String?

    /// The header's line: "Running · pauses in 4 min".
    func headline(now: Date) -> String {
        guard phase == .running, let pausesAt, !turnOpen else { return word }
        guard let left = Self.countdown(pausesAt.timeIntervalSince(now)) else { return "Running · pausing soon" }
        return "Running · pauses in \(left)"
    }

    /// The state in a word or two: the header's line.
    var word: String {
        switch phase {
        case .working: "Working"
        case .running: "Running"
        case .starting: "Starting…"
        case .waitingForMachine: "Waiting for a machine"
        case .pausing: "Pausing…"
        case .paused: "Paused"
        case .shuttingDown: "Shutting down…"
        case .shutDown: "Shut down"
        case .failed: "Failed"
        case .refused: "Not started"
        }
    }

    /// The status mark: getting ready, working, still, or failed.
    var mark: StatusMarkState {
        switch phase {
        case .starting, .waitingForMachine: .boot
        case .working: .work
        case .running, .pausing: .rest
        case .paused, .shuttingDown, .shutDown: .sleep
        case .failed, .refused: .fail
        }
    }

    /// The words depend on the clock (a countdown is showing).
    var counts: Bool { phase == .running && !turnOpen && pausesAt != nil }

    /// Nothing is using it, so it can be paused now.
    var canPause: Bool { phase == .running && !turnOpen }

    /// The machine sheet's title.
    var title: String {
        switch phase {
        case .working: "The agent is using the machine"
        case .running: "The machine is on"
        case .starting: "The machine is starting"
        case .waitingForMachine: "Waiting for a free machine"
        case .pausing: "The machine is pausing"
        case .paused: "The machine is paused"
        case .shuttingDown: "The machine is shutting down"
        case .shutDown: "The machine is shut down"
        case .failed: "The machine failed"
        case .refused: "No machine was started"
        }
    }

    /// What the state means and what it costs, under the title.
    var explanation: String {
        switch phase {
        case .running where turnOpen, .working:
            "It's billed while it runs, and pauses by itself after the turn, once nothing uses it."
        case .running, .starting:
            "It's billed while it runs, and pauses by itself when nothing uses it."
        case .waitingForMachine:
            "All your machines are busy. This one starts by itself when one is free; nothing is billed until then."
        case .pausing:
            "Only its disk is kept, which costs almost nothing."
        case .paused:
            "It's stopped. Only its disk is kept, which costs almost nothing. Send a message to pick up where you left off."
        case .shuttingDown:
            "Your work is being saved. It comes back on a new machine when you send a message."
        case .shutDown:
            "It was removed and costs nothing. Your work is saved and comes back on a new machine when you send a message."
        case .failed:
            "Send a message to try again on a new machine."
        case .refused:
            "The server did not accept this thread. The note under your message says why. Nothing is billed."
        }
    }

    /// The sheet's "Pauses" row: "After this turn", "In 4 min".
    func pausesValue(now: Date) -> String? {
        switch phase {
        case .working, .running:
            if turnOpen { return "After this turn" }
            guard let pausesAt else { return nil }
            return Self.countdown(pausesAt.timeIntervalSince(now)).map { "In \($0)" } ?? "Soon"
        default:
            return nil
        }
    }

    /// The sheet's "Shuts down" row: "3 days after it pauses", "In 2 days 4 hours".
    func shutsDownValue(now: Date) -> String? {
        switch phase {
        case .working, .running, .pausing:
            return shutsDownAfterSecs.map { "\(Formats.duration($0)) after it pauses" }
        case .paused:
            guard let shutsDownAt else { return nil }
            let left = Int64(shutsDownAt.timeIntervalSince(now).rounded(.up))
            return left > 0 ? "In \(Formats.duration(left))" : "Soon"
        default:
            return nil
        }
    }

    /// Time left, counted down: whole minutes rounded up from a minute,
    /// then seconds ("4 min", "40 s"). Nil once it is due.
    static func countdown(_ interval: TimeInterval) -> String? {
        let seconds = Int(interval.rounded(.up))
        if seconds <= 0 { return nil }
        if seconds < 60 { return "\(seconds) s" }
        return "\((seconds + 59) / 60) min"
    }
}
