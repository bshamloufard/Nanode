import NanodeProto

// What the parts of a turn say, read the same way wherever they are told:
// the thread's screen (`ThreadMapper`) and the Live Activity (`LiveCard`).

nonisolated extension Item {
    /// The mark of an agent that is at this: reasoning is thinking, a call
    /// on the files channel is writing (reading or editing a file), and
    /// anything else is working.
    var mark: StatusMarkState {
        switch detail {
        case .reasoning: .think
        case .toolCall(let call): call.channel == .files ? .write : .work
        case .agentMessage, .unknown: .work
        }
    }
}

nonisolated extension StepStatus {
    /// How a call that is over went, by what the machine said of it.
    init(ended tool: ToolStatus?) {
        self = switch tool {
        case .some(.error): .error
        case .some(.running): .interrupted
        default: .ok
        }
    }
}

nonisolated extension TurnCompleted {
    /// Why an aborted turn stopped.
    var stopReason: String {
        switch abortedBy {
        case .some(.user): "Stopped by you"
        case .some(.maxTurn): "Stopped: the turn reached its longest time"
        case .some(.noEvents): "Stopped: the machine went quiet"
        case .some(.offline): "Stopped: the machine was lost"
        default: "Stopped"
        }
    }

    /// Why a failed turn failed.
    var failure: String {
        error.map { $0.message.isEmpty ? $0.code.rawValue : $0.message } ?? "The turn failed"
    }
}

nonisolated extension String {
    /// A branch's ref by the name people use: "refs/heads/main" is "main".
    var branchName: String { hasPrefix("refs/heads/") ? String(dropFirst("refs/heads/".count)) : self }
}
