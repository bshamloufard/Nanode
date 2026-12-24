import NanodeProto

/// How far one thread is read: what was asked here, and what the server took.
///
/// Every event of a thread on screen moves it, and every `PUT …/read`
/// answers with a `thread.patch` to each device. So a position waits
/// ``EngineOptions/readDelay`` for a higher one, and one request is out per
/// thread. Leaving the thread, or the app, sends what waits at once.
struct ReadMark {
    /// Asked for and not yet sent.
    private(set) var waiting: Int64?
    /// Sent and not yet answered.
    private(set) var out: Int64?
    /// The highest the server took.
    private(set) var taken: Int64 = 0
    /// A request is out, or about to be sent again.
    var isSending = false
    /// The thread was left: nothing higher is coming, so nothing waits.
    var isLeft = false
    /// Sends what waits.
    var timer: Task<Void, Never>?

    mutating func cancelTimer() {
        timer?.cancel()
        timer = nil
    }

    /// How far the thread is read as far as this device knows.
    var highest: Int64 { max(waiting ?? 0, out ?? 0, taken) }

    /// Read up to `seq`; no further than `known`, what the server says, or
    /// what was asked before changes nothing.
    mutating func ask(_ seq: Int64, known: Int64) {
        isLeft = false
        if seq > max(highest, known) { waiting = seq }
    }

    /// The position to send now, which is then out.
    mutating func take() -> Int64? {
        cancelTimer()
        out = waiting
        waiting = nil
        return out
    }

    /// The server took what was out.
    mutating func accepted() {
        taken = max(taken, out ?? 0)
        out = nil
    }

    /// The server did not take what was out; it waits again when `mayPass`.
    mutating func refused(mayPass: Bool) {
        if mayPass { waiting = max(waiting ?? 0, out ?? 0) }
        out = nil
    }
}
