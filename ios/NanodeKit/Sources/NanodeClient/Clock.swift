import Foundation

/// Time as the client sees it: the wall clock (token expiry), a monotonic
/// clock (silence, throttles) and sleeping. Backoff, ping, silence, the
/// socket's token refresh, the ack timeout and the streaming throttle all go
/// through it, so tests can drive them without waiting.
public protocol EngineClock: Sendable {
    /// The wall-clock time.
    func now() -> Date
    /// A monotonic reading; only differences mean anything.
    func uptime() -> Duration
    /// Sleep for `duration`; throws `CancellationError` when the task is
    /// cancelled.
    func sleep(for duration: Duration) async throws
}

extension EngineClock {
    /// Unix seconds, as Supabase's `expires_at`.
    func unixSeconds() -> Int64 { Int64(now().timeIntervalSince1970.rounded(.down)) }
}

/// The real clock.
public struct SystemClock: EngineClock {
    private let clock = ContinuousClock()
    private let start: ContinuousClock.Instant

    public init() { start = clock.now }

    public func now() -> Date { Date() }

    public func uptime() -> Duration { clock.now - start }

    public func sleep(for duration: Duration) async throws {
        guard duration > .zero else {
            try Task.checkCancellation()
            return
        }
        try await clock.sleep(for: duration)
    }
}

extension Duration {
    /// Seconds as a `Double`.
    var seconds: Double {
        let (s, atto) = components
        return Double(s) + Double(atto) / 1e18
    }
}
