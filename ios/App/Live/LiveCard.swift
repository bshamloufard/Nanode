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
    }

    enum Detail: Equatable, Sendable {
        case code(String)
        case words(String)
    }

    /// The corner opposite the title.
    enum Clock: Equatable, Sendable {
        case runs(since: Date)
        case stopped(since: Date, at: Date)
        case words(String)
        case none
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
    case stop(turn: Date)
    case keepGoing
    case reallyStop(turn: Date)
    case deny(approval: String)
    case approve(approval: String)
    case reply
    case open
    case artifact(String, LiveArtifact)

    var title: String {
        switch self {
        case .stop, .reallyStop: "Stop"
        case .keepGoing: "Keep going"
        case .deny: "Deny"
        case .approve: "Approve"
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
        clock = .runs(since: thread.since.date)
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
            run(thread, hand: hand)
        }
    }

    private mutating func run(_ thread: LiveThread, hand: LiveHand?) {
        let turn = thread.since.date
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
        case .askedToStop(id, turn):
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
        big = StepWords.said(ask.summary, limit: 80)
        if let push = ask.pushDetails {
            detail = .code("\(DisplayText.name(push.repo.cut(60))) → \(DisplayText.name(push.ref.branchName.cut(60)))")
        } else {
            // The agent names the fields itself; the command is the one that counts.
            let fields = ask.details.keys.sorted().compactMap { ask.details[$0]?.stringValue }
            detail = (ask.details["command"]?.stringValue ?? fields.first).map { .code(StepWords.said($0, limit: 120)) }
        }
        clock = thread.until.map { .stopped(since: thread.since.date, at: $0.date) } ?? clock
        buttons = [.deny(approval: ask.approvalID.rawValue), .approve(approval: ask.approvalID.rawValue)]
    }

    private mutating func end(_ thread: LiveThread) {
        clock = thread.until.map { .stopped(since: thread.since.date, at: $0.date) } ?? .none
        buttons = [.open]
        switch thread.end?.status {
        case .some(.completed):
            mark = .done
            if case .did(let step) = small { small = .plain(step) }
            big = thread.said.flatMap(Self.headline) ?? "Done"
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
        return plain.isEmpty ? nil : StepWords.said(plain, limit: 80)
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
