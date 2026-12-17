import Foundation
import NanodeProto

/// What the Live Activity shows, worked out from the news. Every place iOS
/// puts it (the Lock Screen, the Dynamic Island, StandBy, a watch, a car)
/// draws this and decides nothing.
///
/// The words of a step are `StepWords`, the thread screen's own, so the two
/// can never disagree.
nonisolated struct LiveStory: Equatable, Sendable {
    /// The thread that has the activity to itself: the only one, or the one
    /// that needs the user. Nil while several share it as a list.
    var card: LiveCard?
    /// Every thread told, the one to look at first in front.
    var rows: [LiveCard]
    /// How many threads there are, told or not.
    var count: Int

    init(_ news: LiveNews, hand: LiveHand? = nil, lost: Bool = false) {
        rows = news.threads.map { LiveCard($0, news: news, hand: hand, lost: lost) }
        count = news.threads.count + news.more
        card = rows.count == 1 ? rows.first : rows.first { $0.mark == .ask }
        if count > 1, let thread = card?.id {
            let working = news.threads.count { $0.id.rawValue != thread && $0.isRunning } + news.more
            if working > 0 { card?.clock = .words("\(working) \(working == 1 ? "other" : "others") working") }
        }
    }

    /// What stands for all of it where there is room for one mark.
    var first: LiveCard? { card ?? rows.first }
}

private nonisolated extension LiveThread {
    var isRunning: Bool { phase != .ended && phase != .asking }
}

/// One thread on the activity.
nonisolated struct LiveCard: Equatable, Sendable, Identifiable {
    var id: String
    var title: String
    var mark: StatusMarkState
    /// How many updates there have been: each one plays the mark's next beat.
    var beat: Int
    /// What has just happened.
    var small: Line?
    /// What is happening, what is asked, or how it ended.
    var big: String
    /// Under the big line: the exact thing an approval is for, or what went
    /// wrong.
    var detail: Detail?
    var clock: Clock
    var buttons: [LiveButton]

    enum Line: Equatable, Hashable, Sendable {
        /// Over and done: it has a check in front.
        case did(String)
        case plain(String)
        /// Nothing has been heard since.
        case lastHeard(Date)

        var id: String {
            switch self {
            case .did(let words): "did " + words
            case .plain(let words): words
            case .lastHeard(let date): "heard \(date.timeIntervalSince1970)"
            }
        }
    }

    enum Detail: Hashable, Sendable {
        case code(String)
        case words(String)

        var text: String {
            switch self {
            case .code(let text), .words(let text): text
            }
        }
    }

    /// The corner opposite the title.
    enum Clock: Equatable, Sendable {
        case time(since: Date, stopped: Date? = nil)
        case words(String)
        case none
    }

    /// How many lines its big words and what is under them take.
    var lines: Int {
        Self.lines(big, of: Self.headlineLine) + Self.lines(detail?.text ?? "", of: Self.codeLine)
    }

    /// The card for a place with room for no more than `room` lines: what is
    /// cut there is not approved there either.
    func within(lines room: Int) -> LiveCard {
        guard lines > room else { return self }
        var card = self
        card.buttons = buttons.map { if case .approve = $0 { .review } else { $0 } }
        return card
    }

    /// The compact island's word, where what is wanted matters more than
    /// the time.
    var word: String? {
        switch mark {
        case .ask: "Decide"
        case .fail: "Help"
        case .done: "Done"
        case .stop: "Stopped"
        case .offline: "Lost"
        case .rest, .boot, .think, .work, .write, .wait: nil
        }
    }

    /// What the mark says, for VoiceOver.
    var markWords: String {
        switch mark {
        case .rest: "Idle"
        case .boot: "Starting"
        case .think: "Thinking"
        case .work: "Working"
        case .write: "Writing"
        case .wait: "Waiting on something else"
        case .ask: "Needs you"
        case .done: "Done"
        case .fail: "Needs help"
        case .stop: "Stopped"
        case .offline: "Out of touch"
        }
    }
}

/// What a button on the activity does. Those that act do so without opening
/// the app (`LiveIntents`); the rest open it at the right place.
nonisolated enum LiveButton: Hashable, Sendable {
    case stop(turn: Int)
    case keepGoing
    case reallyStop(turn: Int)
    case deny(approval: String)
    case approve(approval: String)
    /// In the place of Approve when what is asked does not fit here: nobody
    /// is asked to approve what they cannot read.
    case review
    case reply
    case open
    case artifact(String, LiveArtifact)

    var title: String {
        switch self {
        case .stop, .reallyStop: "Stop"
        case .keepGoing: "Keep going"
        case .deny: "Deny"
        case .approve: "Approve"
        case .review: "Read it all"
        case .reply: "Reply"
        case .open: "Open thread"
        case .artifact(_, .pullRequest): "Pull request"
        case .artifact(_, .video): "Watch video"
        }
    }
}

nonisolated enum LiveArtifact: Hashable, Sendable { case pullRequest, video }

// MARK: - Reading the news

nonisolated extension LiveCard {
    /// `lost`: nothing has come for so long that what is known is old.
    init(_ thread: LiveThread, news: LiveNews, hand: LiveHand?, lost: Bool) {
        id = thread.id.rawValue
        let name = DisplayText.line(thread.title.cut(80))
        title = name.isEmpty ? "New thread" : name
        beat = Int(truncatingIfNeeded: news.n)
        small = Self.lastStep(thread).map(Line.did)
        clock = .time(since: thread.since.date)
        mark = .think
        big = "Thinking"
        buttons = []

        if thread.phase == .ended {
            end(thread)
        } else if lost {
            mark = .offline
            small = .lastHeard(news.at.date)
            big = "Can’t reach the agent"
            clock = .none
            buttons = [.open]
        } else if thread.phase == .asking, let ask = thread.ask {
            self.ask(ask, thread: thread, hand: hand)
        } else {
            run(thread, news: news, hand: hand)
        }
    }

    private mutating func run(_ thread: LiveThread, news: LiveNews, hand: LiveHand?) {
        let turn = Int(thread.since.millisecondsSince1970)
        switch thread.phase {
        case .starting:
            // Nothing to stop yet: a turn can only be aborted once it is open.
            mark = .boot
            small = nil
            big = "Starting its computer"
            buttons = [.reply]
            return
        case .waiting:
            mark = .wait
            big = "Waiting for " + (thread.task.map { StepWords.said($0, limit: 28) } ?? "a task")
        default:
            if let now = thread.now {
                mark = now.mark
                if case .toolCall(let call) = now.detail { big = StepWords(StepAction(call, title: now.title)).now }
                if case .agentMessage = now.detail { big = "Writing to you" }
            }
        }
        switch hand {
        case .askedToStop(id, turn, let at) where news.at.date.timeIntervalSince(at) < LiveHand.patience:
            small = nil
            big = "Stop the agent?"
            buttons = [.keepGoing, .reallyStop(turn: turn)]
        case .stopping(id, turn):
            big = "Stopping the agent"
        default:
            buttons = [.stop(turn: turn), .reply]
        }
    }

    private mutating func ask(_ ask: ApprovalRequested, thread: LiveThread, hand: LiveHand?) {
        if case .answered(ask.approvalID.rawValue, let approved) = hand {
            small = .did(approved ? "You said yes" : "You said no")
            return
        }
        mark = .ask
        small = nil
        big = StepWords.said(ask.summary, limit: Self.headlineLimit)
        // The agent names the fields itself; the command is the one that counts.
        let first = ask.details.keys.sorted().lazy.compactMap { ask.details[$0]?.stringValue }.first
        let push = ask.pushDetails
        let exact = push.map { "\($0.repo) → \($0.ref.branchName)" } ?? ask.details["command"]?.stringValue ?? first
        detail = exact.map { .code(StepWords.said($0, limit: Self.codeLimit)) }
        // The card has three lines in all for what is asked, and none for a
        // second field. Nor is one whole that the news holds only in part.
        let lines = Self.lines(ask.summary, of: Self.headlineLine) + Self.lines(exact ?? "", of: Self.codeLine)
        let shown = push?.details.count ?? (exact == nil ? 0 : 1)
        let isCut = LineDiff.isCut(ask.summary) || LineDiff.isCut(exact ?? "")
        let isWhole = lines <= 3 && shown == ask.details.count && !isCut
        clock = thread.until.map { .time(since: thread.since.date, stopped: $0.date) } ?? clock
        let approval = ask.approvalID.rawValue
        buttons = [.deny(approval: approval), isWhole ? .approve(approval: approval) : .review]
    }

    private mutating func end(_ thread: LiveThread) {
        clock = thread.until.map { .time(since: thread.since.date, stopped: $0.date) } ?? .none
        buttons = [.open]
        switch thread.end?.status {
        case .some(.completed):
            mark = .done
            if case .did(let step) = small { small = .plain(step) }
            big = thread.said.flatMap(Self.headline) ?? "Done"
            // What came of it goes before the step it ended with.
            if big.count > Self.headlineLine { small = nil }
            if let until = thread.until {
                clock = .words("Took " + Self.length(until.date.timeIntervalSince(thread.since.date)))
            }
            let made: [LiveButton?] = [
                thread.pullRequest.map { .artifact($0.rawValue, .pullRequest) },
                thread.video.map { .artifact($0.rawValue, .video) },
            ]
            if made.contains(where: { $0 != nil }) { buttons = made.compactMap { $0 } }
        case .some(.aborted) where thread.end?.abortedBy == .user:
            mark = .stop
            big = "You stopped the agent"
        default:
            mark = .fail
            small = nil
            big = thread.end == nil ? "It could not start" : "Something went wrong"
            let why = thread.end.map { $0.status == .aborted ? $0.stopReason : $0.failure } ?? thread.problem
            detail = why.map { .words(StepWords.said($0, limit: 120)) }
        }
    }

    /// How much of the big type and of the code a line takes, and how much
    /// of either is worth sending to the page: two lines.
    static let headlineLine = 28, codeLine = 32
    private static let headlineLimit = 64, codeLimit = 64

    /// The lines `text` takes as it is shown; one of several lines of its
    /// own is never whole here.
    private static func lines(_ text: String, of length: Int) -> Int {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.contains(where: \.isNewline) { return .max / 2 }
        return (StepWords.said(text, limit: text.count * 8).count + length - 1) / length
    }

    /// "Ran the tests · 241 passed".
    private static func lastStep(_ thread: LiveThread) -> String? {
        guard let item = thread.last, case .toolCall(let call) = item.detail else { return nil }
        let words = StepWords(StepState(
            id: item.id, action: StepAction(call, title: item.title), status: StepStatus(ended: call.status),
            output: call.output?.text, outputTruncated: call.output?.truncated ?? false, exitCode: call.exitCode))
        return [words.then, words.outcome].compactMap { $0 }.joined(separator: " · ")
    }

    /// The first sentence of what the agent said last.
    static func headline(_ said: String) -> String? {
        let words = MarkdownBlocks.words(said)
        guard let line = words.split(whereSeparator: \.isNewline).first.map(String.init) else { return nil }
        var sentence = line[...]
        line.enumerateSubstrings(in: line.startIndex..., options: [.bySentences, .substringNotRequired]) { _, range, _, stop in
            sentence = line[range]
            stop = true
        }
        let text = sentence.trimmingCharacters(in: .whitespaces)
        let plain = text.hasSuffix(".") || text.hasSuffix(":") ? String(text.dropLast()) : text
        return plain.isEmpty ? nil : StepWords.said(plain, limit: headlineLimit)
    }

    /// "40 sec", "5 min", "1 hr 5 min".
    static func length(_ seconds: TimeInterval) -> String {
        let s = max(1, Int(seconds.rounded()))
        if s < 60 { return "\(s) sec" }
        let m = (s + 30) / 60
        if m < 60 { return "\(m) min" }
        return m % 60 == 0 ? "\(m / 60) hr" : "\(m / 60) hr \(m % 60) min"
    }
}
