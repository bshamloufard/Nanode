import Foundation

/// What the machine's page says under the machine, and the
/// one thing the user can do next. Pure: from the machine's state, what
/// its screen shows and who holds control.
nonisolated struct MachineStory: Equatable {
    var mark: StatusMarkState
    var title: String
    var detail: String?
    /// The detail is a command as the agent typed it.
    var detailIsCode = false
    /// The detail counts down to when the machine pauses.
    var pausesAt: Date?
    var next: Next

    /// The bar's one action.
    enum Next: Equatable {
        case takeControl
        /// Control is held from somewhere else: take it over here.
        case continueHere
        /// Held here, with no screen to drive.
        case handBack
        case start
        case retry
        /// Nothing to do but wait: the bar says what will come, faintly.
        case wait
    }

    init(power: MachinePowerState, view: MachineViewState, shown: LiveViewPhase, canRetry: Bool, detail: String?) {
        self.init(mark: .rest, title: "", next: .wait)
        tell(power, view, shown, canRetry, detail)
        // With no connection nothing can be asked for.
        if view.offline {
            self = MachineStory(mark: .offline, title: "No connection", detail: "This is the last it showed.", next: .wait)
        } else if view.handBackPending {
            self = MachineStory(mark: .ask, title: "Handing back…", detail: "Nanode keeps trying.", next: .wait)
        }
    }

    private init(mark: StatusMarkState, title: String, detail: String? = nil, next: Next) {
        self.mark = mark
        self.title = title
        self.detail = detail
        self.next = next
    }

    private mutating func tell(
        _ power: MachinePowerState, _ view: MachineViewState, _ shown: LiveViewPhase, _ canRetry: Bool, _ detail: String?
    ) {
        switch shown {
        case .idle, .loading:
            self = Self(mark: .boot, title: "Opening the screen", next: .wait)
        case .starting:
            self = Self(mark: .boot, title: "The machine is starting", detail: "Its screen comes on when it's up.", next: .wait)
        case .waitingForMachine:
            self = Self(mark: .boot, title: "Waiting for a machine", detail: "It starts by itself when one is free.", next: .wait)
        case .asleep:
            let gone = power.phase == .shutDown || power.phase == .shuttingDown
            self = Self(mark: .sleep, title: gone ? "The machine is shut down" : "The machine is asleep",
                        detail: gone ? "Your work is saved and comes back with it." : "Your work is as you left it.", next: .start)
        case .unavailable:
            self = Self(mark: .offline, title: "No screen right now", detail: "The machine has none to show at the moment.", next: canRetry ? .retry : .wait)
        case .failed:
            self = Self(mark: .fail, title: "The thread failed", detail: "Its next message tries again on a new machine.", next: .wait)
        case .error(let text):
            self = Self(mark: .fail, title: text, next: canRetry ? .retry : .wait)
        case .showing, .sample:
            if view.controlFromElsewhere {
                self = Self(mark: .ask, title: "Driven from elsewhere", detail: "You have control on another device.", next: .continueHere)
            } else if view.control == .user {
                self = Self(mark: .ask, title: "You're driving", detail: "The agent sees this too", next: .handBack)
            } else if power.phase == .working {
                self = Self(mark: .work, title: "The agent is driving", detail: detail, next: .takeControl)
                detailIsCode = detail != nil
            } else {
                self = Self(mark: .rest, title: "The machine is on", detail: "Nothing is using it.",
                            next: .takeControl)
                pausesAt = power.turnOpen ? nil : power.pausesAt
            }
        }
        // Control held here while the screen is away: the way out stays.
        if view.control == .user, !view.showsScreen || next == .retry || next == .wait { next = .handBack }
        if view.controlPending, next == .wait { next = .takeControl }
    }
}
