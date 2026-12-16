import Foundation

/// Only a later tool call proves that an agent message was a progress
/// update. Keep the last response visible even before the turn ends.
nonisolated enum ThreadLine: Identifiable, Equatable {
    case event(TimelineEntry)
    case work(WorkSequence)

    var id: String {
        switch self {
        case .event(let entry): entry.id
        case .work(let sequence): sequence.id
        }
    }

    static func compose(_ entries: [TimelineEntry]) -> [Self] {
        var lines: [Self] = []
        var start = entries.startIndex
        var workEnd: Int?

        // Only the span before the last tool call (and its trailing
        // thoughts) belongs to activity. The rest is the response.
        func flush(until boundary: Int, ending: TurnEndState? = nil) {
            let response = workEnd ?? start
            let includeTotals = workEnd != nil && response < boundary && ending?.outcome == .completed
            if let workEnd {
                var work = WorkSequence(id: entries[start].id, entries: entries[start..<workEnd])
                if includeTotals { work.detail = ending?.detail }
                lines.append(.work(work))
            }
            lines.append(contentsOf: entries[response..<boundary].map(Self.event))
            if let ending, !includeTotals { lines.append(.event(.turnEnd(ending))) }
        }

        for (index, entry) in entries.enumerated() {
            switch entry {
            case .steps:
                workEnd = index + 1
                continue
            case .reasoning:
                if workEnd == index { workEnd = index + 1 }
                continue
            case .agentText:
                continue
            case .turnEnd(let end):
                flush(until: index, ending: end)
            default:
                // Independent events never disappear inside a disclosure.
                flush(until: index)
                if case .quiet(let state) = entry, state.isMachineRest,
                   case .event(.quiet(let prior)) = lines.last, prior.isMachineRest {
                    lines.removeLast()
                }
                lines.append(.event(entry))
            }
            start = index + 1
            workEnd = nil
        }
        flush(until: entries.endIndex)
        return lines
    }
}

nonisolated enum WorkCategory: String, CaseIterable, Identifiable {
    case files = "Files"
    case browser = "Browser"
    case terminal = "Terminal"
    case computer = "Computer"
    case other = "Tools"
    var id: Self { self }
}

nonisolated struct WorkSequence: Equatable {
    struct Call: Identifiable, Equatable {
        let number: Int
        let step: StepState
        var id: String { step.id }

        /// Show where the run started, where it ended, and every outstanding
        /// issue in between. Keep open details stable when a live run grows.
        static func preview(_ calls: [Self], keeping open: Set<String>) -> [Self] {
            guard calls.count > 5 else { return calls }
            let latest = calls.suffix(2).first?.number ?? 0
            return calls.filter {
                $0.number == calls.first?.number || $0.number >= latest
                    || $0.step.status != .ok || open.contains($0.id)
            }
        }
    }

    enum Note: Identifiable, Equatable {
        case thought(ReasoningState)
        case update(AgentTextState, after: Int)

        var id: String {
            switch self {
            case .thought(let thought): "thought:\(thought.id)"
            case .update(let text, _): "update:\(text.id)"
            }
        }
    }

    let id: String
    private(set) var calls: [Call] = []
    private(set) var notes: [Note] = []
    var detail: String?

    init(id: String, entries: ArraySlice<TimelineEntry>) {
        self.id = id
        for entry in entries {
            switch entry {
            case .steps(let run):
                for step in run.steps { calls.append(Call(number: calls.count + 1, step: step)) }
            case .reasoning(let thought) where !thought.streaming && !thought.text.isEmpty:
                notes.append(.thought(thought))
            case .agentText(let text):
                notes.append(.update(text, after: calls.count))
            default: break
            }
        }
    }

    var categories: [WorkCategory: [Call]] {
        Dictionary(grouping: calls, by: { $0.step.category })
    }
}

nonisolated extension StepState {
    var shortTitle: String {
        switch tool {
        case "write", "edit", "multiedit", "notebookedit", "read":
            let verb = tool == "read" ? "Read" : (tool == "write" ? "Write" : "Edit")
            guard let detail, !detail.hasPrefix("{"), let name = detail.split(separator: "/").last else {
                return "\(verb) file"
            }
            return "\(verb) \(DisplayText.name(name))"
        case "browser_eval": return "Run page script"
        case "browser_snapshot": return "Read page"
        case "browser_open":
            guard let detail, let host = URL(string: detail)?.host else { return "Open page" }
            return "Open \(DisplayText.name(host))"
        case "bash", "shell":
            guard let detail else { return title }
            if detail.contains("&&") || detail.contains("|") || detail.contains("\n") || detail.contains(";") {
                return "Run shell script"
            }
            if let program = detail.prefix(25).split(whereSeparator: \.isWhitespace).first,
               program.count <= 24, program.allSatisfy({ $0.isLetter || $0.isNumber || ".-_".contains($0) }) {
                return "Run \(program)"
            }
            return "Run command"
        default: return title
        }
    }
}
