import Foundation

/// What is said over the machine's rows, and the one thing the user can
/// do next. Pure: from the machine's state, what its screen shows, who
/// holds control and what the agent is doing.
nonisolated struct MachineStory: Equatable {
    var title: String
    var detail: String?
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

    init(
        power: MachinePowerState, view: MachineViewState, shown: LiveViewPhase, canRetry: Bool,
        doing: MachineWork.Doing?
    ) {
        self.init(title: "", next: .wait)
        tell(power, view, shown, canRetry, doing)
        // With no connection nothing can be asked for.
        if view.offline {
            self = MachineStory(title: "No connection", detail: "This is the last it showed.", next: .wait)
        } else if view.handBackPending {
            self = MachineStory(title: "Handing back…", detail: "Nanode keeps trying.", next: .wait)
        }
    }

    private init(title: String, detail: String? = nil, next: Next) {
        self.title = title
        self.detail = detail
        self.next = next
    }

    private mutating func tell(
        _ power: MachinePowerState, _ view: MachineViewState, _ shown: LiveViewPhase, _ canRetry: Bool,
        _ doing: MachineWork.Doing?
    ) {
        // Handed back here: it reads so at once.
        let userHolds = view.control == .user && !view.isHandingBack
        switch shown {
        case .idle, .loading:
            // What the agent does is known before its screen is.
            self = userHolds ? Self(title: "", next: .wait) : Self(at: doing, power)
            if title.isEmpty { title = "Opening the screen" } else { detail = "Opening the screen" }
            pausesAt = nil
            next = .wait
        case .starting:
            self = Self(title: "The machine is starting", detail: "Its screen comes on when it's up.", next: .wait)
        case .waitingForMachine:
            self = Self(title: "Waiting for a machine", detail: "It starts by itself when one is free.", next: .wait)
        case .asleep:
            let gone = power.phase == .shutDown || power.phase == .shuttingDown
            self = Self(
                title: gone ? "The machine is shut down" : "The machine is asleep",
                detail: gone ? "Your work is saved and comes back with it." : "Your work is as you left it.",
                next: .start)
        case .unavailable:
            self = Self(
                title: "No screen right now", detail: "The machine has none to show at the moment.",
                next: canRetry ? .retry : .wait)
        case .failed:
            self = Self(
                title: "The thread failed", detail: "Its next message tries again on a new machine.", next: .wait)
        case .error(let text):
            self = Self(title: text, next: canRetry ? .retry : .wait)
        case .showing, .sample:
            if view.controlFromElsewhere {
                self = Self(
                    title: "Driven from elsewhere", detail: "You have control on another device.", next: .continueHere)
            } else if userHolds {
                self = Self(title: "You're driving", detail: "The agent sees this too", next: .handBack)
            } else {
                self = Self(at: doing, power)
            }
        }
        // Control held here while the screen is away: the way out stays.
        if userHolds, !view.showsScreen || next == .retry || next == .wait { next = .handBack }
        if view.controlPending, next == .wait { next = .takeControl }
    }

    /// Nobody but the agent is at the machine.
    private init(at doing: MachineWork.Doing?, _ power: MachinePowerState) {
        self.init(title: "The machine is on", next: .takeControl)
        switch doing {
        case .driving(let words): (title, detail) = ("The agent is driving", words)
        case .step(let words): (title, detail) = ("The agent is working", words)
        case .thinking: detail = "The agent is thinking."
        case .speaking: detail = "The agent is writing to you."
        case .asking: (title, detail) = ("The machine is waiting", "It goes on when you answer.")
        case nil:
            detail = "Nothing is using it."
            pausesAt = power.turnOpen ? nil : power.pausesAt
        }
    }
}
