import NanodeProto

// One thread as a client holds it: the events applied in `seq` order, the
// text streamed into open items, and the newest `Thread`. Pure state, no
// I/O. A port of crates/nanode-cli/src/log.rs (events.md, guarantees 7 and
// 10; client-protocol.md, Opening and `thread.patch`), followed by what an
// app needs on top, in separate extensions below: paging and the store,
// then the thread's background tasks.

/// Where a subscription is in its opening sequence.
public enum Phase: Sendable, Hashable {
    /// Not subscribed.
    case idle
    /// `subscribe` sent; `baseline` not yet received. Anything still
    /// arriving belongs to the previous subscription.
    case subscribing
    /// `baseline` received; the replay is arriving.
    case replaying
    /// `caught_up` received; events and deltas arrive live.
    case live
}

/// What became of an event.
public enum EventOutcome: Sendable, Hashable {
    /// Its `seq` was the next one: it was applied.
    case applied
    /// Its `seq` was already applied: dropped.
    case duplicate
    /// Its `seq` is more than one past the last applied: a gap. The client
    /// resubscribes from `lastApplied`.
    case gap(expected: Int64, got: Int64)
    /// Not for this subscription (it arrived while a resubscription was
    /// opening, or before the position was known): dropped without counting
    /// as a gap.
    case ignored
}

/// What became of a delta.
public enum DeltaOutcome: Sendable, Hashable {
    /// Applied at the end of the held text: `text` was appended.
    case appended
    /// Applied at an earlier offset: the held text was cut back and the delta
    /// appended (a repair after a reconnect).
    case rewound
    /// Its offset is past the held text: ignored until the next snapshot,
    /// repair delta or `item.completed`.
    case gap
    /// Before `caught_up`, or for an item already completed: ignored.
    case ignored
}

/// Text held for one open item and delta kind: `text` is everything from
/// scalar `base` on (`base` is a snapshot's `text_offset`).
public struct Held: Sendable, Hashable {
    /// Unicode scalars before `text` that the client does not hold.
    public private(set) var base: Int64
    /// The text from `base` on.
    public private(set) var text: String
    private var scalars: Int

    public init(base: Int64 = 0, text: String = "") {
        self.base = base
        self.text = text
        scalars = text.unicodeScalars.count
    }

    /// Scalars of the item the client accounts for: `base` plus the length
    /// of `text`.
    public var length: Int64 { base + Int64(scalars) }

    /// Whether nothing is held.
    public var isEmpty: Bool { length == 0 }

    /// Take in the text of a delta (events.md, guarantee 10).
    mutating func apply(offset: Int64, _ more: String) -> DeltaOutcome {
        if offset > length { return .gap }
        if offset < base {
            // Starts before the window the client holds: everything held is
            // after it, so the delta replaces it.
            self = Held(base: offset, text: more)
            return .rewound
        }
        // Nearly every delta continues the text. Only one that does not has
        // its place counted from the start.
        let rewinds = offset < length
        if rewinds {
            scalars = Int(offset - base)
            let cut = text.unicodeScalars.index(text.startIndex, offsetBy: scalars)
            text.unicodeScalars.removeSubrange(cut...)
        }
        text += more
        scalars += more.unicodeScalars.count
        return rewinds ? .rewound : .appended
    }
}

/// An open item and delta kind, the key of held text.
public struct HeldKey: Sendable, Hashable {
    public var itemID: String
    public var kind: DeltaKind

    public init(itemID: String, kind: DeltaKind) {
        self.itemID = itemID
        self.kind = kind
    }
}

/// The client's copy of one thread.
public struct ThreadLog: Sendable {
    /// The thread.
    public let threadID: UUIDString
    /// The last `seq` applied, when known.
    public private(set) var lastApplied: Int64?
    /// The events applied (and, see the extension, seeded or prepended), in
    /// `seq` order, without gaps.
    public private(set) var events: [Event] = []
    /// The newest `Thread` seen.
    public private(set) var thread: NanodeThread?
    /// The subscription's phase.
    public private(set) var phase: Phase = .idle
    var open: [HeldKey: Held] = [:]
    /// Ids of the items whose `item.completed` was applied.
    public private(set) var completedItemIDs: Set<String> = []

    // Extension state (see below).
    var lowestStoredSeq: Int64?
    public private(set) var terminals: [TerminalInfo] = []
    public private(set) var desktop: DesktopInfo?
    /// The thread's background tasks, in the order the machine lists them,
    /// with tasks started since at the end (see ``BackgroundTask``).
    public private(set) var tasks: [BackgroundTask] = []

    /// A log that starts after `afterSeq` (0 for the whole history), or, with
    /// `nil`, at whatever is latest when the subscription opens.
    public init(threadID: UUIDString, afterSeq: Int64?) {
        self.threadID = threadID
        lastApplied = afterSeq
    }

    /// The text held for an open item, when any.
    public func held(itemID: String, kind: DeltaKind) -> Held? {
        open[HeldKey(itemID: itemID, kind: kind)]
    }

    /// Call when a `subscribe` goes out; returns the `after_seq` it must carry.
    public mutating func subscribing() -> Int64? {
        phase = .subscribing
        return lastApplied
    }

    /// The socket closed; nothing more arrives for this subscription.
    public mutating func disconnected() {
        phase = .idle
    }

    /// `baseline`: the thread as the subscription opens.
    public mutating func onBaseline(_ thread: NanodeThread) {
        if lastApplied == nil {
            // Subscribed from the latest event: the log starts here.
            lastApplied = thread.lastSeq
        }
        applyThread(thread)
        phase = .replaying
    }

    /// `thread.patch` (or a `Thread` from the API): kept only when its `rev`
    /// is higher than the one held. Returns whether it was kept.
    @discardableResult
    public mutating func applyThread(_ thread: NanodeThread) -> Bool {
        if let held = self.thread, held.rev >= thread.rev { return false }
        self.thread = thread
        return true
    }

    /// An `event`.
    public mutating func onEvent(_ event: Event) -> EventOutcome {
        let outcome = outcome(of: event)
        if outcome == .applied { append(event) }
        return outcome
    }

    /// What ``onEvent(_:)`` would make of an event, with nothing applied: a
    /// client that keeps its log on disk stores an event before applying it.
    public func outcome(of event: Event) -> EventOutcome {
        guard let last = lastApplied else { return .ignored }
        if event.seq <= last { return .duplicate }
        if event.seq == last + 1 { return .applied }
        // Left over from the subscription being replaced; the new one
        // replays from `last`.
        if phase == .subscribing || phase == .idle { return .ignored }
        return .gap(expected: last + 1, got: event.seq)
    }

    /// `caught_up`: the snapshot of open items. Returns a gap when the
    /// snapshot is ahead of the last applied event.
    public mutating func onCaughtUp(_ caughtUp: CaughtUp) -> EventOutcome {
        let last = lastApplied ?? caughtUp.seq
        lastApplied = last
        if caughtUp.seq > last {
            return .gap(expected: last + 1, got: caughtUp.seq)
        }
        for item in caughtUp.openItems where !completedItemIDs.contains(item.itemID) {
            open[HeldKey(itemID: item.itemID, kind: item.kind)] = Held(base: item.textOffset, text: item.text)
        }
        terminals = caughtUp.terminals
        desktop = caughtUp.desktop
        // Every end up to `seq` is applied to this list: a task it shows
        // ended has had its end, and a `task.ended` that follows is a second.
        tasks = caughtUp.tasks.map { reported($0, endSeen: $0.state != .running) }
        phase = .live
        return .applied
    }

    /// A `delta` (events.md, guarantee 10).
    public mutating func onDelta(_ delta: Delta) -> DeltaOutcome {
        if phase != .live || completedItemIDs.contains(delta.itemID) { return .ignored }
        // In place: a copy of the held text for every delta would make a
        // message cost its length squared.
        return open[HeldKey(itemID: delta.itemID, kind: delta.kind), default: Held()]
            .apply(offset: delta.offset, delta.text)
    }

    mutating func append(_ event: Event) {
        lastApplied = event.seq
        applyEffects(event)
        events.append(event)
    }

    mutating func applyEffects(_ event: Event) {
        // Only these types change what the log holds; skip reading the rest.
        guard Self.effectTypes.contains(event.type) else { return }
        switch event.body {
        case .itemCompleted(let item):
            // `item.completed` replaces whatever was accumulated.
            // `item.started` never clears text already held.
            open = open.filter { $0.key.itemID != item.id }
            completedItemIDs.insert(item.id)
        case .terminalOpened(let info):
            terminals.removeAll { $0.terminalID == info.terminalID }
            terminals.append(info)
        case .terminalClosed(let closed):
            terminals.removeAll { $0.terminalID == closed.terminalID }
        case .desktopState(let state):
            desktop = DesktopInfo(running: state.running, control: state.control)
        case .taskStarted(let started):
            taskStarted(started, at: event.ts)
        case .taskEnded(let ended):
            taskEnded(ended, at: event.ts)
        default:
            break
        }
    }

    static let effectTypes: Set<String> = [
        "item.completed", "terminal.opened", "terminal.closed", "desktop.state", "task.started", "task.ended",
    ]
}

// MARK: - What an app needs on top of log.rs

/// The state a log is seeded with from the device's store, so a thread opens
/// without replaying its history in memory.
public struct ThreadLogSeed: Sendable, Hashable {
    /// The last `seq` the store applied; `nil` when it holds nothing.
    public var lastApplied: Int64?
    /// The lowest `seq` the store holds (its range is `lowSeq…lastApplied`).
    public var lowSeq: Int64?
    /// The stored `Thread` (the highest `rev` seen).
    public var thread: NanodeThread?
    /// Ids of items the store knows completed, so a snapshot does not reopen
    /// one and its late deltas are ignored.
    public var completedItemIDs: Set<String>
    /// The newest stored events to hold in memory: contiguous and ending at
    /// `lastApplied`. Events that are not are left out.
    public var events: [Event]

    public init(
        lastApplied: Int64?, lowSeq: Int64? = nil, thread: NanodeThread? = nil, completedItemIDs: Set<String> = [],
        events: [Event] = []
    ) {
        self.lastApplied = lastApplied
        self.lowSeq = lowSeq
        self.thread = thread
        self.completedItemIDs = completedItemIDs
        self.events = events
    }
}

/// A run of events that did not continue from the position held.
public struct SeqGap: Sendable, Hashable {
    public var expected: Int64
    public var got: Int64

    public init(expected: Int64, got: Int64) {
        self.expected = expected
        self.got = got
    }
}

/// What became of a page fetched with `after_seq` (after a `resync`, or to
/// catch up over HTTP).
public struct PageResult: Sendable, Hashable {
    /// The events applied, in order: store each before showing it.
    public var applied: [Event] = []
    /// Events already applied, dropped.
    public var duplicates = 0
    /// The page did not continue from `lastApplied`: nothing from `gap.got`
    /// on was applied.
    public var gap: SeqGap?
    /// The log has no position yet, so nothing was applied.
    public var positionUnknown = false
}

/// What became of a page of older events fetched with `before_seq` (or read
/// from the store).
public struct PrependResult: Sendable, Hashable {
    /// The events put before those held, in order.
    public var prepended: [Event] = []
    /// The page did not end right below the oldest event held, so nothing
    /// was prepended.
    public var gap: SeqGap?
    /// The log now holds `seq` 1: there is nothing older.
    public var reachedStart = false
}

/// What to do after a `resync`.
public struct ResyncPlan: Sendable, Hashable {
    /// Page `GET …/events?after_seq=` from here.
    public var afterSeq: Int64
    /// Until this `seq` is applied, then subscribe again.
    public var lastSeq: Int64
    /// How many events are missing.
    public var missing: Int64 { max(0, lastSeq - afterSeq) }
}

/// What became of a `thread.patch`.
public enum ThreadPatchOutcome: Sendable, Hashable {
    /// The thread was replaced.
    case applied
    /// Its `rev` was not higher than the one held: ignored.
    case stale
    /// The thread is gone: remove it and everything stored for it.
    case deleted
    /// For another thread: ignored.
    case otherThread
}

extension ThreadLog {
    /// A log seeded from the store. Its position is `seed.lastApplied`; it
    /// holds `seed.events` in memory.
    public init(threadID: UUIDString, seed: ThreadLogSeed) {
        self.init(threadID: threadID, afterSeq: seed.lastApplied ?? seed.events.last?.seq)
        thread = seed.thread
        completedItemIDs = seed.completedItemIDs
        if let last = lastApplied {
            var kept: [Event] = []
            var next = last
            for event in seed.events.reversed() {
                guard event.seq == next else { break }
                kept.append(event)
                next -= 1
            }
            events = kept.reversed()
            for event in events { applyEffects(event) }
        }
        lowestStoredSeq = [seed.lowSeq, events.first?.seq].compactMap { $0 }.min()
    }

    /// All text held for open items, by item and delta kind.
    public var heldTexts: [HeldKey: Held] { open }

    /// The ids of the items with text held.
    public var openItemIDs: Set<String> { Set(open.keys.map(\.itemID)) }

    /// The lowest `seq` held in memory or in the store, when any.
    public var lowSeq: Int64? {
        [lowestStoredSeq, events.first?.seq].compactMap { $0 }.min()
    }

    /// The `before_seq` for the next older page from the server: the lowest
    /// `seq` held anywhere, or the next one when nothing is held.
    public var nextBeforeSeq: Int64? {
        lowSeq ?? lastApplied.map { $0 + 1 }
    }

    /// Whether older events exist than any held (in memory or the store).
    public var hasOlder: Bool {
        guard let before = nextBeforeSeq else { return false }
        return before > 1
    }

    /// The `subscribe` op to send now, with the phase moved to `subscribing`.
    public mutating func subscribeMessage() -> ClientMessage {
        .subscribe(Subscribe(threadID: threadID, afterSeq: subscribing()))
    }

    /// `baseline` as the server sends it.
    public mutating func onBaseline(_ baseline: Baseline) {
        onBaseline(baseline.thread)
    }

    /// `thread.patch`, in either form.
    public mutating func apply(patch: ThreadPatch) -> ThreadPatchOutcome {
        guard patch.threadID == threadID else { return .otherThread }
        switch patch {
        case .full(let thread): return applyThread(thread) ? .applied : .stale
        case .deleted: return .deleted
        }
    }

    /// `resync`: the server dropped the subscription instead of replaying.
    /// Page from `afterSeq` up to `lastSeq` with ``applyPage(_:)``, then
    /// subscribe again; or, when that is too many, ``resetToLatest()`` and
    /// subscribe from the latest event.
    public mutating func onResync(_ resync: Resync) -> ResyncPlan {
        phase = .idle
        return ResyncPlan(afterSeq: lastApplied ?? 0, lastSeq: resync.lastSeq)
    }

    /// A page fetched with `after_seq`, in ascending order. Each event is
    /// applied by the same rule as ``onEvent(_:)``, whatever the phase; the
    /// first one past the next `seq` stops the page.
    @discardableResult
    public mutating func applyPage(_ page: [Event]) -> PageResult {
        let result = result(ofPage: page)
        for event in result.applied { append(event) }
        return result
    }

    /// What ``applyPage(_:)`` would make of a page, with nothing applied:
    /// `applied` is then what to store first.
    public func result(ofPage page: [Event]) -> PageResult {
        var result = PageResult()
        guard var last = lastApplied else {
            result.positionUnknown = !page.isEmpty
            return result
        }
        for event in page {
            if event.seq <= last {
                result.duplicates += 1
            } else if event.seq == last + 1 {
                last = event.seq
                result.applied.append(event)
            } else {
                result.gap = SeqGap(expected: last + 1, got: event.seq)
                break
            }
        }
        return result
    }

    /// Older events, in ascending order, that end right below the oldest
    /// event held in memory (or at `lastApplied` when none is held). Events
    /// at or above that boundary are dropped as duplicates. They never move
    /// `lastApplied`.
    public mutating func prepend(_ page: [Event]) -> PrependResult {
        var result = PrependResult()
        guard let boundary = events.first?.seq ?? lastApplied.map({ $0 + 1 }) else { return result }
        let older = page.filter { $0.seq < boundary }
        guard let newest = older.last else {
            result.reachedStart = boundary == 1
            return result
        }
        guard newest.seq == boundary - 1 else {
            result.gap = SeqGap(expected: boundary - 1, got: newest.seq)
            return result
        }
        var kept: [Event] = [newest]
        var next = newest.seq - 1
        for event in older.dropLast().reversed() {
            guard event.seq == next else { break }
            kept.append(event)
            next -= 1
        }
        kept.reverse()
        for event in kept where event.type == "item.completed" {
            if case .itemCompleted(let item) = event.body { completedItemIDs.insert(item.id) }
        }
        learnTaskFacts(fromOlder: kept)
        events.insert(contentsOf: kept, at: 0)
        if let low = lowestStoredSeq { lowestStoredSeq = min(low, kept[0].seq) }
        result.prepended = kept
        result.reachedStart = kept[0].seq == 1
        return result
    }

    /// Drop the events held in memory, keeping the position, to bound memory
    /// on a long thread. The store still holds them (``lowSeq`` keeps
    /// counting them when the log was seeded with the store's `lowSeq`).
    public mutating func dropEventsFromMemory() {
        if let first = events.first?.seq {
            lowestStoredSeq = min(lowestStoredSeq ?? first, first)
        }
        events.removeAll()
    }

    /// Forget everything held and start again from the latest event: for a
    /// gap too large to fetch. The next `subscribe` carries no `after_seq`.
    public mutating func resetToLatest() {
        lastApplied = nil
        events.removeAll()
        open.removeAll()
        completedItemIDs.removeAll()
        lowestStoredSeq = nil
        terminals = []
        desktop = nil
        tasks = []
        phase = .idle
    }
}

// MARK: - Background tasks

/// A background task as the client knows it: what the machine last reported
/// (``info``), with what only the thread's events say (``itemID``, ``end``).
///
/// The list in ``ThreadLog/tasks`` follows events.md and the handoff:
/// - `caught_up.tasks` replaces it, and so does `GET …/tasks`
///   (``ThreadLog/replaceTasks(_:askedAfter:)``); `task.started` and
///   `task.ended` are applied as they arrive.
/// - A task that is not in the list is over, whatever its events say (its
///   end was not seen: the machine was lost).
/// - A second `task.ended` for a task already seen ended is ignored.
/// - What an event said is kept when a report replaces the list, and a task
///   whose end was seen never runs again, whatever an older report says.
public struct BackgroundTask: Sendable, Hashable, Identifiable {
    /// As the machine last reported it (`caught_up`, `GET …/tasks`, a stop's
    /// answer), with the `task.*` events since applied. Its `outputBytes`
    /// moves only with a new report: output is not streamed.
    public var info: TaskInfo
    /// The `task_start` tool call that started it (`task.started.item_id`).
    public var itemID: String?
    /// Its `task.ended`, once seen: who stopped it and how long it ran.
    public var end: TaskEnded?
    /// An end was seen: its `task.ended`, or a `caught_up` that lists it
    /// ended. Another `task.ended` is then a second one.
    var endSeen: Bool

    public init(info: TaskInfo, itemID: String? = nil, end: TaskEnded? = nil) {
        self.info = info
        self.itemID = itemID
        self.end = end
        endSeen = end != nil
    }

    public var id: String { info.taskID }

    public var isRunning: Bool { info.state == .running }

    /// Who stopped it (with state `stopped`), once its `task.ended` is seen.
    public var stoppedBy: TaskStoppedBy? { end?.stoppedBy }

    /// How long it ran: its `task.ended`'s, else the report's start and end;
    /// nil while it runs.
    public var durationMs: Int64? {
        if let end { return end.durationMs }
        guard let endedAt = info.endedAt else { return nil }
        return max(0, endedAt.millisecondsSince1970 - info.startedAt.millisecondsSince1970)
    }
}

extension ThreadLog {
    /// The listed task with this id. Nil means it is over or never was.
    public func task(id: String) -> BackgroundTask? {
        tasks.first { $0.id == id }
    }

    /// Put the machine's list (`GET …/tasks`) in place of the one held.
    /// `askedAfter` is ``lastApplied`` when the list was asked for: the
    /// answer may be older than the events applied while it was out, so
    /// those are applied again on top of it.
    public mutating func replaceTasks(_ list: [TaskInfo], askedAfter: Int64?) {
        tasks = list.map { reported($0, endSeen: false) }
        guard let askedAfter else { return }
        for event in events where event.seq > askedAfter && event.type.hasPrefix("task.") {
            applyEffects(event)
        }
    }

    /// One task as the machine reports it now (a stop's answer), in place of
    /// the one held, or added.
    public mutating func updateTask(_ info: TaskInfo) {
        let task = reported(info, endSeen: false)
        if let i = tasks.firstIndex(where: { $0.id == info.taskID }) {
            tasks[i] = task
        } else {
            tasks.append(task)
        }
    }

    /// A reported task, with what the log knows of it kept. A report is
    /// positioned in the log only when it is a `caught_up` (`endSeen`): a
    /// `GET …/tasks` or stop answer can come before the `task.ended` that
    /// says who stopped it.
    func reported(_ info: TaskInfo, endSeen: Bool) -> BackgroundTask {
        let held = task(id: info.taskID)
        var task = BackgroundTask(info: info, itemID: held?.itemID, end: held?.end)
        task.endSeen = endSeen || held?.endSeen == true
        if task.isRunning, let held, held.endSeen, !held.isRunning {
            task.info.state = held.info.state
            task.info.exitCode = held.info.exitCode
            task.info.endedAt = held.info.endedAt
        }
        return task
    }

    mutating func taskStarted(_ started: TaskStarted, at ts: Timestamp) {
        if let i = tasks.firstIndex(where: { $0.id == started.taskID }) {
            tasks[i].itemID = tasks[i].itemID ?? started.itemID
            return
        }
        let info = TaskInfo(
            taskID: started.taskID, title: started.title, command: started.command, state: .running,
            notify: started.notify, startedAt: ts)
        tasks.append(BackgroundTask(info: info, itemID: started.itemID))
    }

    mutating func taskEnded(_ ended: TaskEnded, at ts: Timestamp) {
        // Not listed: over already. Seen ended: a second end (events.md).
        guard let i = tasks.firstIndex(where: { $0.id == ended.taskID }), !tasks[i].endSeen else { return }
        tasks[i].end = ended
        tasks[i].endSeen = true
        guard tasks[i].isRunning else { return }  // a report already says how it ended
        tasks[i].info.state = ended.status.taskState
        tasks[i].info.exitCode = ended.exitCode
        tasks[i].info.endedAt = ts
    }

    /// An older page tells listed tasks what started them and how they
    /// ended. Its first `task.ended` for a task is earlier than any held, so
    /// it is the one kept.
    mutating func learnTaskFacts(fromOlder page: [Event]) {
        var ended: Set<String> = []
        for event in page where event.type.hasPrefix("task.") {
            switch event.body {
            case .taskStarted(let started):
                guard let i = tasks.firstIndex(where: { $0.id == started.taskID }) else { continue }
                tasks[i].itemID = tasks[i].itemID ?? started.itemID
            case .taskEnded(let end):
                guard let i = tasks.firstIndex(where: { $0.id == end.taskID }), ended.insert(end.taskID).inserted
                else { continue }
                tasks[i].end = end
                tasks[i].endSeen = true
            default:
                break
            }
        }
    }
}
