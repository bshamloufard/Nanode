import NanodeProto

// The timeline reducer (docs/specs/ios-b-timeline.md): a thread's events in,
// what the thread screen shows out. Pure, no I/O, no clock; rebuilt from
// stored events whenever the app wants and never stored itself. It is given
// only events `ThreadLog` applied.
//
// Streaming text is not the reducer's: the caller overlays `ThreadLog`'s
// held text on an item by item id and delta kind. Grouping (by turn, by
// day) is the interface's: entries stay one per event or item.

// MARK: - Entries

/// What became of an input (`message.user` or `trigger.received`, by its
/// `seq`; events.md, Conversation).
public enum InputFate: Sendable, Hashable {
    /// No fate yet: waiting for the agent (or for the thread to wake).
    case queued
    /// It started a turn (`turn.started.input_seqs`).
    case startedTurn(turnID: UUIDString?)
    /// The harness took it into a running turn (`turnID` set) or handled it
    /// without starting one (`turnID` nil) (`input.consumed`).
    case consumed(turnID: UUIDString?)
    /// It was dropped before the harness took it (`input.cancelled`).
    case cancelled(CancelReason)
}

/// Where an item is.
public enum ItemState: Sendable, Hashable {
    /// Started, not completed: overlay the held text.
    case open
    /// `item.completed` arrived: render from the item alone.
    case completed
    /// Its turn ended without its `item.completed` (the control plane
    /// closed the turn): render what is held, or the title, as interrupted.
    case interrupted
}

/// An agent message, reasoning item, tool call or item of an unknown kind
/// (a generic step showing `item.title`).
public struct TimelineItem: Sendable, Hashable {
    /// As `item.started` gave it, replaced whole by `item.completed`.
    public var item: Item
    public var state: ItemState
    /// The turn it belongs to.
    public var turnID: UUIDString?
    /// The `ts` of `item.started`; nil when only `item.completed` is held.
    public var startedAt: Timestamp?
    /// The `ts` of `item.completed`.
    public var completedAt: Timestamp?

    public init(
        item: Item, state: ItemState, turnID: UUIDString?, startedAt: Timestamp?, completedAt: Timestamp? = nil
    ) {
        self.item = item
        self.state = state
        self.turnID = turnID
        self.startedAt = startedAt
        self.completedAt = completedAt
    }

    /// The delta kind to overlay held text with (`text`, `reasoning`,
    /// `tool_output`); nil for an unknown kind.
    public var deltaKind: DeltaKind? { item.detail.deltaKind }
}

/// How an approval was resolved.
public struct ApprovalResolution: Sendable, Hashable {
    public var resolved: ApprovalResolved
    /// The `seq` and `ts` of `approval.resolved`.
    public var seq: Int64
    public var ts: Timestamp

    public init(resolved: ApprovalResolved, seq: Int64, ts: Timestamp) {
        self.resolved = resolved
        self.seq = seq
        self.ts = ts
    }
}

/// What a timeline row is.
public enum TimelineEntryKind: Sendable, Hashable {
    /// `message.user`, with its fate.
    case userMessage(MessageUser, fate: InputFate)
    /// `trigger.received`, with its fate. See ``TimelineEntry/runURL``.
    case trigger(TriggerReceived, fate: InputFate)
    /// An item, from `item.started` and `item.completed`.
    case item(TimelineItem)
    /// `approval.requested`, joined to its `approval.resolved` (nil: pending).
    /// Only `push_default_branch` is enforced; every other kind is the
    /// agent's own request.
    case approval(ApprovalRequested, resolution: ApprovalResolution?)
    /// `artifact.created`.
    case artifact(ArtifactCreated)
    /// `notice`.
    case notice(Notice)
    /// `git.pushed`; ``ThreadTimeline/approval(id:)`` finds the approval
    /// named by its `approvalID`.
    case gitPushed(GitPushed)
    /// A quiet line: `thread.state`, with its reason.
    case threadState(ThreadStateChanged)
    /// A quiet line: `thread.restored` (restored on a new machine).
    case restored(ThreadRestored)
    /// How a turn ended (`turn.completed`): status, `aborted_by`, error, usage.
    case turnEnded(TurnCompleted)
    /// `task.started`: a background task started here. What it is doing now
    /// is the engine's task list's to say (by `taskID`), not the log's.
    case taskStarted(TaskStarted)
    /// `task.ended`, joined to the `task.started` it ends (nil while that is
    /// in an older page not held). A second `task.ended` for the same task
    /// makes no row.
    case taskEnded(TaskEnded, started: TaskStarted?)
    /// `thread.spawned`: the agent started another thread, to link to.
    case threadSpawned(ThreadSpawned)
    /// `context.compacted`: the harness summarised the conversation so far
    /// and carried on from the summary. The log itself is whole.
    case compacted(ContextCompacted)
}

/// One row of the timeline.
public struct TimelineEntry: Identifiable, Sendable, Hashable {
    /// Stable while the row streams and when older events are put in front:
    /// `item:<item_id>` for items, `approval:<approval_id>` for approvals,
    /// `event:<seq>` for the rest.
    public var id: String
    /// The `seq` of the event that made the row (`item.started` for an
    /// item, or `item.completed` when its start is not held;
    /// `approval.requested` for an approval).
    public var seq: Int64
    /// That event's `ts`.
    public var ts: Timestamp
    /// That event's `turn_id`.
    public var turnID: UUIDString?
    public var kind: TimelineEntryKind
    /// For an input sent while a turn was open: the `seq` of the event that
    /// gave it its fate, which is where in the thread the agent heard it.
    /// Nil while it waits, and for every other row.
    public var heardSeq: Int64?

    public init(
        id: String, seq: Int64, ts: Timestamp, turnID: UUIDString?, kind: TimelineEntryKind, heardSeq: Int64? = nil
    ) {
        self.id = id
        self.seq = seq
        self.ts = ts
        self.turnID = turnID
        self.kind = kind
        self.heardSeq = heardSeq
    }

    /// The fate of a user message or trigger; nil for any other row.
    public var fate: InputFate? {
        switch kind {
        case .userMessage(_, let fate), .trigger(_, let fate): fate
        default: nil
        }
    }

    /// The item of an item row.
    public var item: TimelineItem? {
        if case .item(let item) = kind { return item }
        return nil
    }

    /// A trigger's `ref.run_url`, when it has one (open only on an explicit tap).
    public var runURL: String? {
        if case .trigger(let t, _) = kind { return t.ref["run_url"]?.stringValue }
        return nil
    }
}

// MARK: - Summary types

/// The open turn.
public struct OpenTurn: Sendable, Hashable {
    public var id: UUIDString?
    /// The `ts` of its `turn.started`. Nil while that is in an older page
    /// not held, and so are its inputs and its trigger.
    public var startedAt: Timestamp?
    public var inputSeqs: [Int64]
    public var trigger: TurnTrigger?
    /// What comes after this `seq` came in the turn: that of its
    /// `turn.started`, or the last one not held.
    public var seq: Int64

    public init(id: UUIDString?, startedAt: Timestamp?, inputSeqs: [Int64], trigger: TurnTrigger?, seq: Int64) {
        self.id = id
        self.startedAt = startedAt
        self.inputSeqs = inputSeqs
        self.trigger = trigger
        self.seq = seq
    }
}

/// How the last turn held ended, for a status pill.
public struct TurnEnd: Sendable, Hashable {
    public var turnID: UUIDString?
    public var seq: Int64
    public var ts: Timestamp
    public var completed: TurnCompleted

    public init(turnID: UUIDString?, seq: Int64, ts: Timestamp, completed: TurnCompleted) {
        self.turnID = turnID
        self.seq = seq
        self.ts = ts
        self.completed = completed
    }

    public enum Outcome: Sendable, Hashable {
        /// `completed`.
        case done
        /// `aborted` (see `completed.abortedBy`).
        case stopped
        /// `failed` (see `completed.error`).
        case failed
        /// A status this build does not know.
        case other
    }

    public var outcome: Outcome {
        switch completed.status {
        case .completed: .done
        case .aborted: .stopped
        case .failed: .failed
        default: .other
        }
    }
}

/// An item that is open, and the delta kinds to overlay on it.
public struct TimelineOpenItem: Sendable, Hashable {
    public var itemID: String
    public var deltaKinds: [DeltaKind]

    public init(itemID: String, deltaKinds: [DeltaKind]) {
        self.itemID = itemID
        self.deltaKinds = deltaKinds
    }
}

/// A notice and where it was.
public struct NoticeAt: Sendable, Hashable {
    public var notice: Notice
    public var seq: Int64
    public var ts: Timestamp

    public init(notice: Notice, seq: Int64, ts: Timestamp) {
        self.notice = notice
        self.seq = seq
        self.ts = ts
    }
}

// MARK: - The reducer

/// What a thread screen shows, reduced from the thread's events.
///
/// Feed it events in `seq` order with ``apply(_:)`` (amortised constant
/// time per event), an older page with ``prepend(_:)`` (linear: it replays
/// what it holds), or everything with ``init(events:)``. All three give equal
/// values for the same events.
public struct ThreadTimeline: Sendable, Equatable {
    /// The rows, in log order.
    public private(set) var entries: [TimelineEntry] = []

    /// The open turn, or nil. One whose `turn.started` is older than
    /// ``lowSeq`` (a long one, or a thread opened from its latest event) is
    /// known from the first event held that names it.
    public private(set) var openTurn: OpenTurn?
    /// How the last turn held ended.
    public private(set) var lastTurnEnd: TurnEnd?
    /// The approvals with no resolution held, oldest first.
    public private(set) var pendingApprovals: [ApprovalRequested] = []
    /// The artifacts, in log order.
    public private(set) var artifacts: [ArtifactCreated] = []
    /// The terminals as the events give them (the engine overlays `caught_up`).
    public private(set) var terminals: [TerminalInfo] = []
    /// The desktop as the last `desktop.state` gives it.
    public private(set) var desktop: DesktopState?
    /// The header, from `thread.created`.
    public private(set) var header: ThreadCreated?
    /// The last `thread.state` held.
    public private(set) var lastThreadState: ThreadStateChanged?
    /// The highest and lowest `seq` held.
    public private(set) var highSeq: Int64?
    public private(set) var lowSeq: Int64?

    // Indexes, so `apply` never rescans.
    private var itemIndex: [String: Int] = [:]
    private var approvalIndex: [UUIDString: Int] = [:]
    private var inputIndex: [Int64: Int] = [:]
    private var fates: [Int64: InputFate] = [:]
    /// Inputs that came while a turn was open.
    private var sentMidTurn: Set<Int64> = []
    /// Resolutions whose request is not held (an older page not loaded).
    private var unmatchedResolutions: [UUIDString: ApprovalResolution] = [:]
    /// Open items by turn, to mark them interrupted when the turn ends.
    private var openItemsByTurn: [UUIDString?: [String]] = [:]
    private var openItemOrder: [String] = []
    private var lastNotices: [ErrorCode: NoticeAt] = [:]
    /// Background tasks by id: their start when held, and which have ended.
    private var taskStarts: [String: TaskStarted] = [:]
    private var endedTasks: Set<String> = []
    /// Every event held, parsed once, so an older page can be put in front
    /// by replaying without reading JSON again.
    private var records: [Record] = []

    private struct Record: Sendable, Equatable {
        var seq: Int64
        var ts: Timestamp
        var turnID: UUIDString?
        var body: EventBody
    }

    public init() {}

    /// A timeline of these events (sorted by `seq`; repeats dropped).
    public init(events: [Event]) {
        self.init()
        var seen = Set<Int64>()
        for event in events.sorted(by: { $0.seq < $1.seq }) where seen.insert(event.seq).inserted {
            reduce(Record(seq: event.seq, ts: event.ts, turnID: event.turnID, body: event.body))
        }
    }

    /// The next event. One at or below ``highSeq`` is ignored.
    public mutating func apply(_ event: Event) {
        if let high = highSeq, event.seq <= high { return }
        reduce(Record(seq: event.seq, ts: event.ts, turnID: event.turnID, body: event.body))
    }

    /// The next events, in order.
    public mutating func apply(contentsOf events: [Event]) {
        for event in events { apply(event) }
    }

    /// An older page, put in front. Events at or above ``lowSeq`` are
    /// ignored. Fates, joins and interrupted items come out as if every
    /// event had been applied in order.
    public mutating func prepend(_ events: [Event]) {
        var seen = Set<Int64>()
        let older =
            events
            .filter { event in lowSeq.map { event.seq < $0 } ?? true }
            .sorted { $0.seq < $1.seq }
            .filter { seen.insert($0.seq).inserted }
            .map { Record(seq: $0.seq, ts: $0.ts, turnID: $0.turnID, body: $0.body) }
        guard !older.isEmpty else { return }
        let all = older + records
        self = ThreadTimeline()
        for record in all { reduce(record) }
    }

    // MARK: Queries

    /// What became of the input with this `seq` (`.queued` until one of
    /// `turn.started`, `input.consumed` or `input.cancelled` names it).
    public func fate(ofInputSeq seq: Int64) -> InputFate {
        fates[seq] ?? .queued
    }

    /// The items that are open, in log order, with the delta kinds to overlay.
    public var openItems: [TimelineOpenItem] {
        openItemOrder.map { id in
            let kinds = itemIndex[id].flatMap { entries[$0].item?.deltaKind }.map { [$0] } ?? []
            return TimelineOpenItem(itemID: id, deltaKinds: kinds)
        }
    }

    /// The row of an item.
    public func itemEntry(id: String) -> TimelineEntry? {
        itemIndex[id].map { entries[$0] }
    }

    /// The row of an approval.
    public func approvalEntry(id: UUIDString) -> TimelineEntry? {
        approvalIndex[id].map { entries[$0] }
    }

    /// An approval's request, when held (for a `git.pushed` row's link).
    public func approval(id: UUIDString) -> ApprovalRequested? {
        guard let i = approvalIndex[id], case .approval(let request, _) = entries[i].kind else { return nil }
        return request
    }

    /// The row of an input (`message.user` or `trigger.received`) by its `seq`.
    public func inputEntry(seq: Int64) -> TimelineEntry? {
        inputIndex[seq].map { entries[$0] }
    }

    /// The last notice with this code.
    public func lastNotice(code: ErrorCode) -> NoticeAt? {
        lastNotices[code]
    }

    /// Whether the thread holds events from `seq` 1.
    public var reachesStart: Bool { lowSeq == 1 }

    // MARK: Reduction

    private mutating func reduce(_ r: Record) {
        records.append(r)
        highSeq = max(highSeq ?? r.seq, r.seq)
        lowSeq = min(lowSeq ?? r.seq, r.seq)
        noteTurn(of: r)

        switch r.body {
        case .messageUser(let m):
            addInput(r, .userMessage(m, fate: fate(ofInputSeq: r.seq)))
        case .triggerReceived(let t):
            addInput(r, .trigger(t, fate: fate(ofInputSeq: r.seq)))
        case .turnStarted(let t):
            openTurn = OpenTurn(id: r.turnID, startedAt: r.ts, inputSeqs: t.inputSeqs, trigger: t.trigger, seq: r.seq)
            for seq in t.inputSeqs { setFate(.startedTurn(turnID: r.turnID), of: seq, at: r.seq) }
        case .inputConsumed(let c):
            setFate(.consumed(turnID: r.turnID), of: c.inputSeq, at: r.seq)
        case .inputCancelled(let c):
            for seq in c.inputSeqs { setFate(.cancelled(c.reason), of: seq, at: r.seq) }
        case .turnCompleted(let t):
            endTurn(r, t)
        case .itemStarted(let item):
            startItem(r, item)
        case .itemCompleted(let item):
            completeItem(r, item)
        case .approvalRequested(let a):
            let resolution = unmatchedResolutions.removeValue(forKey: a.approvalID)
            guard approvalIndex[a.approvalID] == nil else { return }
            approvalIndex[a.approvalID] = entries.count
            add(r, id: "approval:\(a.approvalID)", .approval(a, resolution: resolution))
            if resolution == nil { pendingApprovals.append(a) }
        case .approvalResolved(let a):
            let resolution = ApprovalResolution(resolved: a, seq: r.seq, ts: r.ts)
            guard let i = approvalIndex[a.approvalID] else {
                // Its request is not held: nothing to show until it is.
                if unmatchedResolutions[a.approvalID] == nil { unmatchedResolutions[a.approvalID] = resolution }
                return
            }
            guard case .approval(let request, .none) = entries[i].kind else { return }  // first resolution wins
            entries[i].kind = .approval(request, resolution: resolution)
            pendingApprovals.removeAll { $0.approvalID == a.approvalID }
        case .artifactCreated(let a):
            artifacts.append(a)
            add(r, .artifact(a))
        case .notice(let n):
            lastNotices[n.code] = NoticeAt(notice: n, seq: r.seq, ts: r.ts)
            add(r, .notice(n))
        case .gitPushed(let g):
            add(r, .gitPushed(g))
        case .threadState(let s):
            lastThreadState = s
            add(r, .threadState(s))
        case .threadRestored(let t):
            add(r, .restored(t))
        case .threadCreated(let t):
            header = t
        case .terminalOpened(let info):
            terminals.removeAll { $0.terminalID == info.terminalID }
            terminals.append(info)
        case .terminalClosed(let closed):
            terminals.removeAll { $0.terminalID == closed.terminalID }
        case .desktopState(let d):
            desktop = d
        case .taskStarted(let t):
            taskStarts[t.taskID] = t
            add(r, .taskStarted(t))
        case .taskEnded(let t):
            // A task can be reported ended twice (events.md); the first wins.
            guard endedTasks.insert(t.taskID).inserted else { return }
            add(r, .taskEnded(t, started: taskStarts[t.taskID]))
        case .threadSpawned(let t):
            add(r, .threadSpawned(t))
        case .contextCompacted(let c):
            add(r, .compacted(c))
        case .capsuleWritten, .unknown, .invalid:
            break
        }
    }

    /// What the agent does names the turn that is open and no other
    /// (events.md, What the daemon may write), so the turn is known even
    /// when its start is not held.
    private mutating func noteTurn(of r: Record) {
        guard openTurn == nil, let turn = r.turnID else { return }
        switch r.body {
        case .itemStarted, .itemCompleted, .contextCompacted, .inputConsumed:
            openTurn = OpenTurn(id: turn, startedAt: nil, inputSeqs: [], trigger: nil, seq: r.seq - 1)
        default: break
        }
    }

    private mutating func add(_ r: Record, id: String? = nil, _ kind: TimelineEntryKind) {
        entries.append(TimelineEntry(id: id ?? "event:\(r.seq)", seq: r.seq, ts: r.ts, turnID: r.turnID, kind: kind))
    }

    private mutating func addInput(_ r: Record, _ kind: TimelineEntryKind) {
        inputIndex[r.seq] = entries.count
        if openTurn != nil { sentMidTurn.insert(r.seq) }
        add(r, kind)
    }

    private mutating func setFate(_ fate: InputFate, of seq: Int64, at fateSeq: Int64) {
        // Every input has exactly one fate; a repeat is dropped.
        guard fates[seq] == nil else { return }
        fates[seq] = fate
        guard let i = inputIndex[seq] else { return }
        if sentMidTurn.contains(seq) { entries[i].heardSeq = fateSeq }
        switch entries[i].kind {
        case .userMessage(let m, _): entries[i].kind = .userMessage(m, fate: fate)
        case .trigger(let t, _): entries[i].kind = .trigger(t, fate: fate)
        default: break
        }
    }

    private mutating func startItem(_ r: Record, _ item: Item) {
        // `item.started` never replaces what is held for the item.
        guard itemIndex[item.id] == nil else { return }
        itemIndex[item.id] = entries.count
        add(r, id: "item:\(item.id)", .item(TimelineItem(item: item, state: .open, turnID: r.turnID, startedAt: r.ts)))
        openItemOrder.append(item.id)
        openItemsByTurn[r.turnID, default: []].append(item.id)
    }

    private mutating func completeItem(_ r: Record, _ item: Item) {
        guard let i = itemIndex[item.id] else {
            // Its start is not held: the completed item is the row.
            itemIndex[item.id] = entries.count
            add(
                r, id: "item:\(item.id)",
                .item(TimelineItem(item: item, state: .completed, turnID: r.turnID, startedAt: nil, completedAt: r.ts)))
            return
        }
        guard case .item(var held) = entries[i].kind else { return }
        let wasOpen = held.state == .open
        // `item.completed` replaces whatever was held.
        held.item = item
        held.state = .completed
        held.completedAt = r.ts
        entries[i].kind = .item(held)
        if wasOpen { closeOpenItem(item.id, turn: held.turnID) }
    }

    private mutating func endTurn(_ r: Record, _ t: TurnCompleted) {
        // Items of this turn with no `item.completed` never get one.
        for id in openItemsByTurn.removeValue(forKey: r.turnID) ?? [] {
            guard let i = itemIndex[id], case .item(var held) = entries[i].kind, held.state == .open else { continue }
            held.state = .interrupted
            entries[i].kind = .item(held)
            openItemOrder.removeAll { $0 == id }
        }
        if let open = openTurn, open.id == r.turnID || open.id == nil || r.turnID == nil {
            openTurn = nil
        }
        lastTurnEnd = TurnEnd(turnID: r.turnID, seq: r.seq, ts: r.ts, completed: t)
        add(r, .turnEnded(t))
    }

    private mutating func closeOpenItem(_ id: String, turn: UUIDString?) {
        openItemOrder.removeAll { $0 == id }
        openItemsByTurn[turn]?.removeAll { $0 == id }
        if openItemsByTurn[turn]?.isEmpty == true { openItemsByTurn[turn] = nil }
    }
}
