/// The engine's timings and sizes. The defaults are the spec's; tests
/// shorten or zero some.
public struct EngineOptions: Sendable {
    /// First reconnect delay; doubles up to ``backoffMax``.
    public var backoffStart: Duration = .milliseconds(500)
    public var backoffMax: Duration = .seconds(15)
    /// A `ping` op this often.
    public var pingInterval: Duration = .seconds(20)
    /// With nothing from the server for this long the socket is taken as
    /// lost.
    public var silenceLimit: Duration = .seconds(45)
    /// A `send` with no `ack` in this long is sent again.
    public var ackTimeout: Duration = .seconds(10)
    /// At most one streaming update per thread this often (30 a second).
    /// Zero: every delta at once.
    public var streamingInterval: Duration = .milliseconds(34)
    /// How long a read position waits for a higher one before it is sent
    /// (``SyncEngine/markRead(threadID:seq:)``). Zero: at once.
    public var readDelay: Duration = .seconds(1)
    /// Events loaded into memory when a thread opens.
    public var openEventsLimit = 400
    /// Events per page of ``SyncEngine/loadOlder(_:)``.
    public var olderPageSize = 200
    /// Events per page after a `resync` (and for verify).
    public var resyncPageSize = 2000
    /// Past this many missing events a `resync` drops the thread's stored
    /// events and subscribes from the latest instead of paging.
    public var resyncDropThreshold: Int64 = 5000
    /// While a subscription replays, events are stored, applied and emitted
    /// in batches of up to this many (and at `caught_up`).
    public var replayBatch = 200
    /// How long ``SyncEngine/openTerminal(threadID:terminalID:cols:rows:)``
    /// waits for `term.attached`: a little past the server's own 90 s, so
    /// its `unavailable` comes first.
    public var terminalOpenTimeout: Duration = .seconds(95)
    /// Unread output a terminal channel may hold before it is detached and
    /// its stream ends with `.connectionLost`.
    public var terminalBufferLimit = 4 << 20

    public init() {}
}
