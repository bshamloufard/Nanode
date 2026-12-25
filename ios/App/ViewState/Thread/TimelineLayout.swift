import Foundation

// How the entries of a thread stand on the page: which rows there are, in
// what order, and the room above each. It is worked out from the entries
// and the status alone, so the same thread always reads the same way, and
// a row that has not moved is equal to what it was.

/// One row of the page.
nonisolated struct TimelineRowState: Identifiable, Sendable, Equatable {
    enum Content: Sendable, Equatable {
        case entry(ThreadEntry)
        /// What the turn is doing, and once it is over how it ended: one
        /// row from the turn's first moment to its last.
        case now(NowState)
    }

    var id: String
    var content: Content
    /// The room above it, in points, and the same while its run is folded.
    var gap: CGFloat
    var foldedGap: CGFloat
    /// The run it is a part of, where that can fold.
    var run: String?
    /// It goes away as its run folds.
    var folds = false
    /// All of the run's work, for the one sentence that comes in its place.
    /// It is a part of the first row that goes away and not a row of its
    /// own: a lazy stack guesses the height of rows it has not laid out,
    /// and loses its place among many that have none.
    var summary: WorkState?
    /// It shares a card with the row above it, or with the one below.
    var joinsAbove = false
    var joinsBelow = false
}

nonisolated enum NowState: Sendable, Equatable {
    /// `joined`: the work above goes on into it.
    case doing(ThreadStatusState, joined: Bool)
    case ended(TurnEndState)
}

nonisolated enum TimelineLayout {
    /// The room a one-line row keeps inside itself above and below its
    /// words, so that a finger can hit it. It counts towards the gaps.
    static let hold: CGFloat = 11
    /// The room between the header and the first thing on the page.
    private static let top: CGFloat = 16

    /// `isCut`: there is more of the thread before the first entry.
    static func rows(
        _ entries: [ThreadEntry], status: ThreadStatusState?, isCut: Bool = false
    ) -> [TimelineRowState] {
        let live = status.flatMap { $0.isUnderWay ? $0 : nil }
        let place = live == nil ? nil : self.place(ofNowIn: entries)

        var rows: [TimelineRowState] = []
        rows.reserveCapacity(entries.count + 1)
        /// The kind of the last row that takes up room: the next one stands
        /// off from it.
        var above: Kind?
        // A turn's row is named after what the turn answers. A message
        // taken in mid-turn is answered from there on, by a new row under
        // it: the old one would have to cross the message to get there.
        var answers = "start"
        var named = Set<String>()
        func name() -> String {
            let id = "now:" + answers
            return named.insert(id).inserted ? id : "\(id):\(rows.count)"
        }
        func addNow(_ state: NowState) {
            var gap = self.gap(above, .line)
            if case .doing(_, joined: true) = state { gap = 0 }
            rows.append(TimelineRowState(id: name(), content: .now(state), gap: gap, foldedGap: gap))
            above = .line
        }
        func addLive(after index: Int) {
            guard let live else { return }
            var joined = false
            if index > 0, case .work(let work) = entries[index - 1] { joined = work.isLive }
            addNow(.doing(live, joined: joined))
        }

        for (index, entry) in entries.enumerated() {
            if index == place { addLive(after: index) }
            if case .turnEnd(let end) = entry {
                addNow(.ended(end))
                // Another turn may follow with nothing said between them.
                answers = entry.id
                continue
            }
            guard let kind = Kind(entry) else {
                rows.append(TimelineRowState(id: entry.id, content: .entry(entry), gap: 0, foldedGap: 0))
                continue
            }
            let gap = gap(above, kind)
            var row = TimelineRowState(id: entry.id, content: .entry(entry), gap: gap, foldedGap: gap)
            if entry.isListed, let last = rows.indices.last, case .entry(let previous) = rows[last].content,
                previous.isListed
            {
                rows[last].joinsBelow = true
                row.joinsAbove = true
                row.gap = 0
                row.foldedGap = 0
            }
            rows.append(row)
            if kind == .input { answers = entry.id }
            above = kind
        }
        if place == entries.count { addLive(after: entries.count) }
        return folding(rows, isCut: isCut)
    }

    // MARK: Runs

    /// Marks what folds away with each run, and leaves the sentence it folds
    /// into where that began. What the user says while the agent works
    /// stays where it was said, so a run can have a sentence before it and
    /// one after.
    private static func folding(_ rows: [TimelineRowState], isCut: Bool) -> [TimelineRowState] {
        var out: [TimelineRowState] = []
        out.reserveCapacity(rows.count + rows.count / 8)
        var start = 0
        var run: String?
        var folds = false
        var isWhole = !isCut
        while start < rows.count {
            if rows[start].isInput {
                isWhole = true
                out.append(rows[start])
                start += 1
                continue
            }
            let end = rows[start...].firstIndex { $0.isInput || $0.isEnd } ?? rows.count
            let isOver = end < rows.count && rows[end].isEnd
            // Named after what it answers, which stays as the run grows.
            let name = run ?? "run:" + (start > 0 ? rows[start - 1].id : "start")
            run = name
            if isWhole, let told = told(rows[start..<end], of: name, isOver: isOver) {
                out += told
                folds = true
            } else {
                out += rows[start..<end]
            }
            start = end
            if isOver {
                var row = rows[end]
                if folds { row.run = name }
                out.append(row)
                start += 1
                run = nil
                folds = false
                isWhole = true
            }
        }
        return out
    }

    /// A part of a run that folds; nil when there is nothing to gain. One
    /// stretch of work is its own summary.
    private static func told(_ rows: ArraySlice<TimelineRowState>, of run: String, isOver: Bool) -> [TimelineRowState]?
    {
        let works = rows.compactMap(\.work)
        guard works.count > 1, let lastWork = rows.lastIndex(where: { $0.work != nil }) else { return nil }
        let lastWords = rows.lastIndex(where: \.isWords)
        var out = Array(rows)
        var above: Kind? = .input
        var isTold = false
        for index in out.indices {
            // Its last words are what came of it.
            let isAnswer = rows.startIndex + index == lastWords && (isOver || rows.startIndex + index > lastWork)
            out[index].run = run
            out[index].folds = out[index].isDetail && !isAnswer
            if out[index].folds {
                guard !isTold else { continue }
                isTold = true
                out[index].summary = WorkState(
                    id: "sum:" + works[0].id, parts: rows.flatMap(\.told), isLive: works.last?.isLive == true)
                out[index].foldedGap = gap(above, .line)
                above = .line
            } else if let kind = out[index].kind {
                if out[index].gap > 0 { out[index].foldedGap = gap(above, kind) }
                above = kind
            }
        }
        return out
    }

    /// After everything the agent has heard: what still waits for it stands
    /// below. With nothing before it, the message is what the turn is about.
    private static func place(ofNowIn entries: [ThreadEntry]) -> Int {
        var place = entries.count
        while place > 0, entries[place - 1].waits { place -= 1 }
        return place == 0 ? entries.count : place
    }

    // MARK: Rhythm

    fileprivate enum Kind: Equatable {
        /// The user's words, or what stood in for them.
        case input
        /// The agent's words.
        case words
        /// One line about something; it holds room inside itself.
        case line
        /// Something made or asked for: a card.
        case thing
        /// A point the thread passes.
        case landmark

        /// Nil for a row that takes no room.
        init?(_ entry: ThreadEntry) {
            switch entry {
            case .userMessage, .trigger: self = .input
            case .agentText: self = .words
            case .work, .agents, .taskMoment, .notice, .turnEnd: self = .line
            case .artifact, .changes: self = .thing
            // One that is gone is told in a line.
            case .startedThread(let started): self = started.row == nil ? .line : .thing
            case .landmark: self = .landmark
            case .approval(let approval): self = approval.resolution == .pending ? .thing : .line
            case .unreadChanges: return nil
            }
        }

        var hold: CGFloat { self == .line ? TimelineLayout.hold : 0 }
    }

    /// The distance from one thing to the next, seen between their words.
    private static func gap(_ above: Kind?, _ below: Kind) -> CGFloat {
        guard let above else { return top - below.hold }
        let wanted: CGFloat =
            switch (above, below) {
            // Made together, seen together.
            case (.thing, .thing): 8
            // The hour belongs to what follows it.
            case (.landmark, .input): 16
            // A new exchange.
            case (_, .input): 32
            case (.input, _), (.landmark, _), (_, .landmark): 24
            default: 16
            }
        return max(0, wanted - above.hold - below.hold)
    }
}

private nonisolated extension TimelineRowState {
    var kind: TimelineLayout.Kind? {
        switch content {
        case .entry(let entry): TimelineLayout.Kind(entry)
        case .now: .line
        }
    }

    var isInput: Bool { kind == .input }
    var isWords: Bool { kind == .words }

    var isEnd: Bool {
        if case .now(.ended) = content { true } else { false }
    }

    var work: WorkState? {
        if case .entry(.work(let work)) = content { work } else { nil }
    }

    /// What it adds to its run's sentence.
    var told: [WorkPart] {
        switch content {
        case .entry(.work(let work)): work.parts
        case .entry(.landmark(let landmark)): landmark.step.map { [.step($0)] } ?? []
        default: []
        }
    }

    /// The run's sentence says it, or it is how the run got there. What the
    /// sentence cannot say stays: what was made, helpers, what went wrong.
    var isDetail: Bool {
        switch content {
        case .now: false
        case .entry(let entry):
            switch entry {
            case .agentText, .work: true
            case .landmark(let landmark): landmark.isPassing
            case .approval(let approval): approval.resolution != .pending
            case .taskMoment(let moment): !moment.wentWrong
            default: false
            }
        }
    }
}

private nonisolated extension LandmarkState {
    /// The hour belongs to what follows it, whatever the length.
    var isPassing: Bool {
        if case .time = kind { false } else { true }
    }
}

private nonisolated extension TaskMomentState {
    var wentWrong: Bool {
        if case .ended(let status) = kind { status != .finished } else { false }
    }
}

private nonisolated extension ThreadEntry {
    /// Something made that has only a name to show. Several in a row are a
    /// list on one card.
    var isListed: Bool {
        if case .artifact(let artifact) = self { !artifact.isPicture } else { false }
    }

    /// A message behind the open turn: what the turn is doing is not yet
    /// about it.
    var waits: Bool {
        let fate: MessageFate
        switch self {
        case .userMessage(let message): fate = message.fate
        case .trigger(let trigger): fate = trigger.fate
        default: return false
        }
        return fate == .waiting
    }
}
