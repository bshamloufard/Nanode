import Observation

/// The words that came since the thread was last drawn, for what is still
/// going on: the message being written, the thought, what a command prints.
///
/// They come many times a second, and all the rest of the thread stays as it
/// is meanwhile. So `ThreadScreenState` keeps the text it was drawn with,
/// and only what shows a thing that grows reads the rest here. The two
/// together are what the thread is: `screen.with(words.texts)` equals the
/// screen drawn anew (`ThreadWordsTests`).
@MainActor
@Observable
final class LiveWords {
    /// The whole text so far, by item id.
    private(set) var texts: [String: String] = [:]

    func show(_ texts: [String: String]) {
        if self.texts != texts { self.texts = texts }
    }
}

// MARK: - A screen with its words

// Each takes what it holds of `words`, the texts by item id, and is
// otherwise itself.

nonisolated extension AgentTextState {
    func with(_ words: [String: String]) -> AgentTextState {
        guard streaming, let text = words[id] else { return self }
        var grown = self
        grown.text = text
        return grown
    }
}

nonisolated extension StepState {
    func with(_ words: [String: String]) -> StepState {
        guard status == .running, let output = words[id] else { return self }
        var grown = self
        grown.output = output.isEmpty ? nil : output
        return grown
    }
}

nonisolated extension WorkPart {
    func with(_ words: [String: String]) -> WorkPart {
        switch self {
        case .step(let step): return .step(step.with(words))
        case .thought(var thought):
            guard thought.streaming, let text = words[thought.id] else { return self }
            thought.text = text
            return .thought(thought)
        }
    }
}

nonisolated extension WorkState {
    func with(_ words: [String: String]) -> WorkState {
        var grown = self
        grown.parts = parts.map { $0.with(words) }
        return grown
    }
}

nonisolated extension AgentState {
    func with(_ words: [String: String]) -> AgentState {
        var grown = self
        grown.steps = steps.map { $0.with(words) }
        return grown
    }
}

nonisolated extension ThreadStatusState {
    func with(_ words: [String: String]) -> ThreadStatusState {
        guard case .part(let part)? = doing else { return self }
        var grown = self
        grown.doing = .part(part.with(words))
        return grown
    }
}

nonisolated extension NowState {
    /// What it tells of may still have more to say.
    var isGrowing: Bool {
        if case .doing = self { true } else { false }
    }

    func with(_ words: [String: String]) -> NowState {
        guard case .doing(let status, let joined) = self else { return self }
        return .doing(status.with(words), joined: joined)
    }
}

nonisolated extension TimelineEntry {
    func with(_ words: [String: String]) -> TimelineEntry {
        switch self {
        case .agentText(let text): return .agentText(text.with(words))
        case .agents(var fanOut):
            fanOut.agents = fanOut.agents.map { $0.with(words) }
            return .agents(fanOut)
        case .landmark(var landmark):
            landmark.step = landmark.step?.with(words)
            return .landmark(landmark)
        // What is still going on is not in a run yet: the status has it.
        default: return self
        }
    }
}

nonisolated extension ThreadScreenState {
    func with(_ words: [String: String]) -> ThreadScreenState {
        guard !words.isEmpty else { return self }
        var grown = self
        grown.entries = entries.map { $0.with(words) }
        grown.status = status?.with(words)
        return grown
    }
}
