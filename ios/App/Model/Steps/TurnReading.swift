import NanodeProto

// What the parts of a turn say, read the same way wherever they are told:
// the thread's screen (`ThreadMapper`) and the Live Activity (`LiveCard`).

nonisolated extension Item {
    /// The mark of an agent that is at this. A call is read as its words
    /// are, so the two cannot disagree.
    var mark: StatusMarkState {
        switch detail {
        case .reasoning, .unknown: .think
        case .agentMessage: .write
        case .toolCall(let call): call.channel == .agent ? .help : StepWords(StepAction(call, title: title)).kind.mark
        }
    }
}

nonisolated extension StepKind {
    var mark: StatusMarkState {
        switch self {
        case .read, .search, .web: .read
        case .edit, .create: .write
        case .screen: .look
        case .check: .test
        case .ship: .ship
        case .command, .task: .work
        case .note: .think
        }
    }
}

nonisolated extension StepStatus {
    /// How a call that is over went, by what the machine said of it.
    init(ended tool: ToolStatus?) {
        self =
            switch tool {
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
        error.map { $0.code.words($0.message) } ?? "The turn failed"
    }
}

nonisolated extension String {
    /// A branch's ref by the name people use: "refs/heads/main" is "main".
    var branchName: String { hasPrefix("refs/heads/") ? String(dropFirst("refs/heads/".count)) : self }
}

nonisolated extension ErrorCode {
    /// What came with the code, or the code where nothing did.
    func words(_ message: String) -> String { message.isEmpty ? rawValue : message }
}
