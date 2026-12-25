import NanodeProto

/// What the user wrote and the control plane has not acknowledged, in the
/// order written, and how far each row has got.
///
/// It decides which rows may go next; the ``SyncEngine`` sends them, and
/// writes the rows to the store.
struct Outbox {
    /// How a row went out, while its answer is awaited.
    enum Route: Equatable {
        /// The number tells a send from an earlier one of the same row.
        case socket(attempt: Int)
        case http
        /// `POST /v1/threads`.
        case create
    }

    private struct Delivery {
        /// Set while the row is out.
        var route: Route?
        /// Sends a row again that got no `ack`.
        var ackTimer: Task<Void, Never>?
        /// Not again before this, after a failure.
        var notBefore: Duration?
        var failures = 0
        /// Its thread's id was taken and another was chosen: once only.
        var hasNewThreadID = false
    }

    private(set) var rows: [OutboxRow] = []
    private var deliveries: [String: Delivery] = [:]

    // MARK: - Rows

    /// The rows as the store has them. A request that is out stays out: it
    /// outlives the engine being stopped and started.
    mutating func load(_ stored: [OutboxRow]) {
        rows = stored
    }

    func row(_ id: String) -> OutboxRow? {
        rows.first { $0.clientMsgID == id }
    }

    /// A thread's rows, oldest first.
    func rows(of threadID: UUIDString) -> [OutboxRow] {
        rows.filter { $0.threadID == threadID }
    }

    /// Whether the thread was created here and is not yet on the server.
    func isCreating(_ threadID: UUIDString) -> Bool {
        rows.contains { $0.threadID == threadID && $0.isCreate }
    }

    mutating func append(_ row: OutboxRow) {
        rows.append(row)
    }

    mutating func remove(_ id: String) {
        rows.removeAll { $0.clientMsgID == id }
        deliveries.removeValue(forKey: id)?.ackTimer?.cancel()
    }

    /// Move a row to `state`; the row as it is then, or nil when nothing changed.
    mutating func setState(_ id: String, _ state: OutboxRow.State) -> OutboxRow? {
        guard let index = rows.firstIndex(where: { $0.clientMsgID == id }), rows[index].state != state else {
            return nil
        }
        rows[index].state = state
        return rows[index]
    }

    /// Put rows in the place of those with the same ids.
    mutating func replace(_ changed: [OutboxRow]) {
        for row in changed {
            guard let index = rows.firstIndex(where: { $0.clientMsgID == row.clientMsgID }) else { continue }
            rows[index] = row
        }
    }

    // MARK: - Which go next

    /// The rows that may go now, in the order written: a thread's creation
    /// before its messages, and a thread's messages one at a time (the next
    /// goes when the one before is acknowledged). `wake` is when the first
    /// of those waiting out a failure may go.
    func due(at now: Duration, canSendMessages: Bool) -> (rows: [OutboxRow], wake: Duration?) {
        var due: [OutboxRow] = []
        var wake: Duration?
        var blocked: Set<UUIDString> = []
        for row in rows {
            if row.isFailed {
                // A failed message lets the next one past; a failed creation
                // leaves its messages no thread.
                if row.isCreate { blocked.insert(row.threadID) }
                continue
            }
            let delivery = deliveries[row.clientMsgID]
            if let at = delivery?.notBefore, at > now {
                wake = wake.map { min($0, at) } ?? at
                blocked.insert(row.threadID)
                continue
            }
            // One unacknowledged message per thread, on the socket as over
            // HTTP: an error on one can then never put a later one first.
            let isFirst = blocked.insert(row.threadID).inserted
            guard delivery?.route == nil, row.isCreate || (isFirst && canSendMessages) else { continue }
            due.append(row)
        }
        return (due, wake)
    }

    // MARK: - Deliveries

    func route(of id: String) -> Route? {
        deliveries[id]?.route
    }

    mutating func wentOut(_ id: String, by route: Route) {
        deliveries[id, default: Delivery()].route = route
    }

    mutating func awaitAck(_ id: String, _ timer: Task<Void, Never>) {
        let earlier = deliveries[id]?.ackTimer
        earlier?.cancel()
        deliveries[id]?.ackTimer = timer
    }

    /// The row is no longer out: it was answered, or never will be.
    mutating func cameBack(_ id: String) {
        deliveries[id]?.route = nil
        deliveries[id]?.ackTimer?.cancel()
        deliveries[id]?.ackTimer = nil
    }

    /// The socket is gone, and with it the answers to the rows sent on it:
    /// their ids.
    mutating func socketLost() -> [String] {
        let lost = rows.map(\.clientMsgID).filter { if case .socket = route(of: $0) { true } else { false } }
        for id in lost { cameBack(id) }
        return lost
    }

    /// Count a failure that may pass; how many came before it.
    mutating func countFailure(_ id: String) -> Int {
        let before = deliveries[id]?.failures ?? 0
        deliveries[id, default: Delivery()].failures = before + 1
        return before
    }

    mutating func hold(_ id: String, until time: Duration) {
        deliveries[id, default: Delivery()].notBefore = time
    }

    /// The user asked again: start as if it had never failed.
    mutating func forgetFailures(_ id: String) {
        deliveries[id]?.failures = 0
        deliveries[id]?.notBefore = nil
    }

    func hasNewThreadID(_ id: String) -> Bool {
        deliveries[id]?.hasNewThreadID ?? false
    }

    mutating func choseNewThreadID(_ id: String) {
        deliveries[id, default: Delivery()].hasNewThreadID = true
    }
}
