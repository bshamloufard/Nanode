import Foundation

/// The five things there are to ask of a run.
nonisolated enum WorkSort: CaseIterable, Sendable, Hashable {
    case read, changed, checked, asked, shipped

    /// Nil for what is told only in the thread: commands, tasks, notes.
    init?(_ kind: WorkBeat.Kind) {
        switch kind {
        case .thought, .step(.read), .step(.search), .step(.web): self = .read
        case .step(.edit), .step(.create): self = .changed
        case .step(.check), .step(.screen): self = .checked
        case .step(.ship): self = .shipped
        case .step(.command), .step(.task), .step(.note): return nil
        }
    }
}

/// The last run of a thread: the one under way, or the one that ended last.
nonisolated struct ThreadRun: Sendable, Equatable {
    let entries: ArraySlice<ThreadEntry>
    /// Its beginning is not loaded.
    let isCut: Bool

    init(lastOf entries: [ThreadEntry], hasOlder: Bool) {
        var end = entries.count
        if let last = entries.lastIndex(where: \.isTurnEnd), !entries[(last + 1)...].contains(where: \.beginsRun) {
            end = last
        }
        let before = entries[..<end].lastIndex(where: \.isTurnEnd)
        self.entries = entries[(before.map { $0 + 1 } ?? 0)...]
        isCut = before == nil && hasOlder
    }

    var end: TurnEndState? {
        for case .turnEnd(let end) in entries.reversed() { return end }
        return nil
    }

    /// The rows that hold one sort of work, in order.
    func rows(holding sort: WorkSort, words: (StepState) -> StepWords = { StepWords($0) }) -> [ThreadEntry] {
        entries.filter { entry in
            switch entry {
            case .work(let work):
                work.parts.contains { part in
                    switch part {
                    case .thought: sort == .read
                    case .step(let step): WorkSort(.step(words(step).kind)) == sort
                    }
                }
            case .approval: sort == .asked
            case .landmark(let landmark): sort == .shipped && landmark.isPush
            default: false
            }
        }
    }
}

/// What a run has come to so far, a few words for each sort of work.
nonisolated struct RunTally: Sendable, Equatable {
    struct Count: Sendable, Equatable {
        var text = ""
        var added = 0
        var removed = 0
        /// It did not go well, and nothing since has put that right.
        var isTrouble = false
    }

    private(set) var counts: [WorkSort: Count] = [:]

    /// `words` reads a step; a caller that holds the words already gives them.
    init(_ run: ThreadRun, words: (StepState) -> StepWords = { StepWords($0) }) {
        var thought: Int64 = 0
        var steps: [StepWords] = []
        var approvals: [ApprovalState] = []
        for entry in run.entries {
            switch entry {
            case .work(let work):
                for part in work.parts {
                    switch part {
                    case .thought(let part): thought += part.durationMs ?? 0
                    case .step(let step): steps.append(words(step))
                    }
                }
            case .landmark(let landmark):
                if case .pushed(_, let branch, _) = landmark.kind {
                    steps.append(StepWords(.ship, "push", "to \(branch)"))
                } else if let step = landmark.step {
                    steps.append(words(step))
                }
            case .approval(let approval): approvals.append(approval)
            default: continue
            }
        }
        func of(_ sort: WorkSort) -> [StepWords] { steps.filter { WorkSort(.step($0.kind)) == sort } }
        let most = run.isCut ? "at least " : ""
        counts[.read] = Self.read(of(.read), thought: thought, most: most)
        counts[.changed] = Self.changed(of(.changed), most: most)
        counts[.checked] = Self.checked(of(.checked))
        counts[.asked] = approvals.last.map { Count(text: $0.resolution.answer) }
        counts[.shipped] = of(.shipped).last.map { Count(text: $0.clause, isTrouble: $0.isTrouble) }
    }

    private static func files(_ steps: [StepWords]) -> [String] {
        steps.filter { $0.ending == .done }.compactMap(\.path).reduce(into: []) {
            if !$0.contains($1) { $0.append($1) }
        }
    }

    private static func read(_ steps: [StepWords], thought: Int64, most: String) -> Count? {
        let files = files(steps).count
        if files > 0 { return Count(text: most + Formats.plural(Int64(files), "file")) }
        if let last = steps.last { return Count(text: last.clause) }
        return Formats.elapsed(thought).map { Count(text: "thought for \($0)") }
    }

    private static func changed(_ steps: [StepWords], most: String) -> Count? {
        let files = files(steps)
        guard let first = files.first else { return steps.last.map { Count(text: $0.clause, isTrouble: $0.isTrouble) } }
        return Count(
            text: files.count > 1 || !most.isEmpty
                ? most + Formats.plural(Int64(files.count), "file") : StepWords.name(first),
            added: steps.reduce(0) { $0 + $1.added }, removed: steps.reduce(0) { $0 + $1.removed })
    }

    private static func checked(_ steps: [StepWords]) -> Count? {
        guard !steps.isEmpty else { return nil }
        let last = steps.last { $0.kind == .check }
        let page = steps.contains { $0.kind == .screen } ? "the page" : nil
        return Count(
            text: [page, last.map { $0.outcome?.sentenceMiddle ?? $0.clause }].compactMap { $0 }
                .joined(separator: ", "),
            isTrouble: last?.isTrouble == true)
    }
}

private nonisolated extension ThreadEntry {
    var isTurnEnd: Bool {
        if case .turnEnd = self { true } else { false }
    }

    /// After a turn's end, this belongs to the next one.
    var beginsRun: Bool {
        switch self {
        case .userMessage, .trigger, .work, .agentText, .approval: true
        default: false
        }
    }
}

nonisolated extension LandmarkState {
    var isPush: Bool {
        if case .pushed = kind { true } else { false }
    }
}

private nonisolated extension ApprovalAnswer {
    var answer: String {
        switch self {
        case .pending: "waiting for you"
        case .sending: "sending your answer"
        case .approved: "you said yes"
        case .denied: "you said no"
        case .cancelled(let how): "ended \(how)"
        }
    }
}
