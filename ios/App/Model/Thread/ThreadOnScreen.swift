import Foundation
import NanodeClient
import NanodeProto
import NanodeSync

/// The thread on screen: what the engine has told of it, and what the user
/// asked of it here. It changes in place, so an event costs that event and
/// not a copy of the log.
nonisolated struct ThreadOnScreen {
    let id: UUIDString

    // MARK: What the engine told

    private(set) var timeline = ThreadTimeline()
    /// The text held for items that are not over: item id, then delta kind.
    private(set) var streaming: [String: [DeltaKind: String]] = [:]
    private(set) var outbox: [OutboxRow] = []
    private(set) var older = Older.none
    /// Its background tasks, as the engine holds them.
    private(set) var tasks: [BackgroundTask] = []
    /// Its history has come.
    private(set) var isLoaded = false
    private var liveDesktop: DesktopInfo?

    /// The events before the first one held.
    enum Older {
        /// The log is whole.
        case none
        case more
        case loading
        /// They were asked for and did not come. Only a scroll up to them or
        /// a new connection asks again: the run's panel, which wants them
        /// all, would otherwise ask without end while the phone is offline.
        case failed
    }

    // MARK: What was asked for here

    /// The approvals decided here that the log does not hold yet.
    var answered: [String: Bool] = [:]
    /// Artifacts the server no longer has.
    var expiredArtifacts: Set<String> = []
    /// What had changed as each turn ended, by turn end. Empty: asked for,
    /// and none came.
    var changes: [String: [RepoDiffState]] = [:]
    /// The model last picked here, and which request carries it.
    var modelChange: ModelChange?
    var modelRequest = 0
    /// What the link that opened it is for, until the screen has done it.
    var arrival: LiveLink.Place?

    init(id: UUIDString) { self.id = id }

    /// Its messages that the server has not acknowledged yet.
    var pending: [PendingSend] {
        outbox.compactMap { row in
            guard let text = row.text else { return nil }
            var failure: String?
            if case .failed(let code, let message) = row.state { failure = code.words(message) }
            switch row.kind {
            case .message(let message):
                return PendingSend(
                    clientMsgID: message.clientMsgID, text: text, isSteer: message.mode == .steer, failure: failure)
            // A thread's creation carries its first message's id inside:
            // the one the server echoes in `message.user`.
            case .createThread(let create):
                return PendingSend(
                    clientMsgID: create.message?.clientMsgID ?? row.clientMsgID, text: text, isSteer: false,
                    failure: failure)
            }
        }
    }

    /// The desktop as the engine last gave it, else as the log has it.
    var desktop: DesktopInfo? {
        liveDesktop ?? timeline.desktop.map { DesktopInfo(running: $0.running, control: $0.control) }
    }

    // MARK: Updates

    /// What of the screen an update changes.
    enum Change {
        case nothing
        /// The words of things still going on, and nothing around them.
        case words
        case screen
    }

    /// Takes in an update. Those of another thread, and those that are not
    /// about a thread's content, change nothing.
    mutating func apply(_ update: EngineUpdate) -> Change {
        switch update {
        case .threadOpened(let snapshot) where snapshot.threadID == id:
            timeline = ThreadTimeline(events: snapshot.events)
            streaming = [:]
            _ = hold(snapshot.streaming)
            outbox = snapshot.outbox
            liveDesktop = snapshot.desktop
            tasks = snapshot.tasks
            older = snapshot.hasOlder ? .more : .none
            isLoaded = true

        case .eventsAppended(id, let events):
            for event in events {
                timeline.apply(event)
                if case .itemCompleted(let item) = event.body { streaming[item.id] = nil }
            }

        case .eventsPrepended(id, let events, let hasOlder):
            timeline.prepend(events)
            older = hasOlder ? .more : .none

        case .olderEventsFailed(id):
            guard older == .loading else { return .nothing }
            older = .failed

        case .connection(.connected):
            guard older == .failed else { return .nothing }
            older = .more

        case .streaming(id, let text): return hold([text])
        case .streamingTexts(id, let texts): return hold(texts)
        case .outbox(id, let rows): outbox = rows

        case .live(id, _, let desktop, let tasks):
            liveDesktop = desktop
            self.tasks = tasks

        default: return .nothing
        }
        return .screen
    }

    private mutating func hold(_ texts: [StreamingText]) -> Change {
        var change = Change.nothing
        for text in texts {
            if !isMoreWords(text) { change = .screen } else if change == .nothing { change = .words }
            streaming[text.itemID, default: [:]][text.kind] = text.text
        }
        return change
    }

    /// Whether `text` only makes something on the screen longer. The first
    /// words of a message do more: until they come there is no message, and
    /// they end the work before it.
    private func isMoreWords(_ text: StreamingText) -> Bool {
        guard let item = timeline.itemEntry(id: text.itemID)?.item, item.state == .open, item.deltaKind == text.kind
        else { return false }
        guard case .agentMessage(let start) = item.item.detail else { return true }
        return (streaming[text.itemID]?[.text] ?? start).isEmpty == text.text.isEmpty
    }

    /// The whole text so far of each thing that is still going on.
    var words: [String: String] {
        var words: [String: String] = [:]
        for item in timeline.openItems {
            for kind in item.deltaKinds { words[item.itemID] = streaming[item.itemID]?[kind] }
        }
        return words
    }

    /// Someone wants the events before the first one: whether to ask.
    mutating func startLoadingOlder() -> Bool {
        guard older == .more || older == .failed else { return false }
        older = .loading
        return true
    }
}
