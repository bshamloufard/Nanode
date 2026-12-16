import Foundation

// How the entries of a thread stand on the page: which rows there are, in
// what order, and the room above each. It is worked out from the entries
// and the status alone, so the same thread always reads the same way, and
// a row that has not moved is equal to what it was.

/// One row of the page.
nonisolated struct TimelineRowState: Identifiable, Sendable, Equatable {
    enum Content: Sendable, Equatable {
        case entry(TimelineEntry)
        /// What the turn is doing, and once it is over how it ended: one
        /// row from the turn's first moment to its last.
        case now(NowState)
    }

    var id: String
    var content: Content
    /// The room above it, in points.
    var gap: CGFloat
    /// It shares a card with the row above it, or with the one below.
    var joinsAbove = false
    var joinsBelow = false
}

nonisolated enum NowState: Sendable, Equatable {
    /// `joined`: the work above goes on into it, and so does its line.
    case doing(ThreadStatusState, joined: Bool)
    case ended(TurnEndState)
}

nonisolated enum TimelineLayout {
    /// The room a one-line row keeps inside itself above and below its
    /// words, so that a finger can hit it. It counts towards the gaps.
    static let hold: CGFloat = 11
    /// The room between the header and the first thing on the page.
    private static let top: CGFloat = 16

    static func rows(_ entries: [TimelineEntry], status: ThreadStatusState?) -> [TimelineRowState] {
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
            rows.append(TimelineRowState(id: name(), content: .now(state), gap: gap))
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
                rows.append(TimelineRowState(id: entry.id, content: .entry(entry), gap: 0))
                continue
            }
            var row = TimelineRowState(id: entry.id, content: .entry(entry), gap: gap(above, kind))
            if entry.isListed, let last = rows.indices.last, case .entry(let previous) = rows[last].content, previous.isListed {
                rows[last].joinsBelow = true
                row.joinsAbove = true
                row.gap = 0
            }
            rows.append(row)
            if kind == .input { answers = entry.id }
            above = kind
        }
        if place == entries.count { addLive(after: entries.count) }
        return rows
    }

    /// After everything the agent has heard: what still waits for it stands
    /// below. With nothing before it, the message is what the turn is about.
    private static func place(ofNowIn entries: [TimelineEntry]) -> Int {
        var place = entries.count
        while place > 0, entries[place - 1].waits { place -= 1 }
        return place == 0 ? entries.count : place
    }

    // MARK: Rhythm

    private enum Kind: Equatable {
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
        init?(_ entry: TimelineEntry) {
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
        let wanted: CGFloat = switch (above, below) {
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

private nonisolated extension TimelineEntry {
    /// Something made that has only a name to show. Several in a row are a
    /// list on one card.
    var isListed: Bool {
        if case .artifact(let artifact) = self { !artifact.isPicture } else { false }
    }

    /// A message behind the open turn: what the turn is doing is not yet
    /// about it.
    var waits: Bool {
        let fate: InputFate
        switch self {
        case .userMessage(let message): fate = message.fate
        case .trigger(let trigger): fate = trigger.fate
        default: return false
        }
        return fate == .waiting
    }
}
