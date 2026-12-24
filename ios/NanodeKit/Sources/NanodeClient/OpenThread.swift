import NanodeProto
import NanodeSync

/// One thread the interface has open: its log, and what the engine is doing
/// about it. Letting go of it forgets everything the engine holds for an open
/// thread.
///
/// It belongs to the ``SyncEngine`` and never leaves it. Work that waits (a
/// page, a timer) checks afterwards that this is still the thread that is
/// open: one closed and opened again is another `OpenThread`.
final class OpenThread {
    let id: UUIDString
    /// Its place in the order the threads were opened.
    let ordinal: Int
    var log: ThreadLog

    /// Events applied during a replay, for the interface in one piece.
    var unsent: [Event] = []

    /// The pages a `resync` asked for are being fetched.
    var isResyncing = false
    /// Resubscriptions since the last good `caught_up` (gaps, failed resync
    /// pages, `rate_limited`): each one after the first waits.
    var resubscriptions = 0
    var resubscribeTimer: Task<Void, Never>?

    /// A page of older events is being fetched.
    var isLoadingOlder = false
    /// The newest page was asked for, the thread having opened with nothing stored.
    var askedForNewest = false

    /// The texts that grew since the interface was last told.
    var changedTexts: Set<HeldKey> = []
    var streamingTimer: Task<Void, Never>?
    /// When the interface was last told of a text.
    var streamedAt: Duration?

    init(log: ThreadLog, ordinal: Int) {
        id = log.threadID
        self.ordinal = ordinal
        self.log = log
    }

    func cancelTimers() {
        resubscribeTimer?.cancel()
        resubscribeTimer = nil
        streamingTimer?.cancel()
        streamingTimer = nil
    }

    // MARK: - What the interface is told

    /// The `seq` that older events end right below: that of the first event
    /// in memory, or the next one when there is none.
    var olderBoundary: Int64? {
        log.events.first?.seq ?? log.lastApplied.map { $0 + 1 }
    }

    /// Whether events exist before the first one in memory.
    var hasOlder: Bool { olderBoundary.map { $0 > 1 } ?? false }

    /// The held texts of `keys`, in a fixed order.
    func texts(_ keys: some Sequence<HeldKey>) -> [StreamingText] {
        keys.sorted { ($0.itemID, $0.kind.rawValue) < ($1.itemID, $1.kind.rawValue) }.compactMap { key in
            log.held(itemID: key.itemID, kind: key.kind).map {
                StreamingText(itemID: key.itemID, kind: key.kind, text: $0.text, base: $0.base)
            }
        }
    }
}
