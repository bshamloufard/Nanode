import Foundation
import NanodeProto
import Synchronization

/// Why a terminal channel's stream ended.
public enum TerminalEnd: Sendable, Hashable {
    /// The terminal's shell exited (`term.closed` with `exit_code`): the
    /// terminal is gone.
    case exited(code: Int)
    /// This attach ended (`term.closed` without `exit_code`): after a detach
    /// of our own, or the thread went to sleep, or the machine's connection
    /// was lost. The terminal may still be there.
    case detached
    /// The socket closed (or the engine stopped, or the reader fell more
    /// than 4 MiB behind). Attach again with the `terminalID` to go on.
    case connectionLost
}

/// What arrives on a terminal channel.
public enum TerminalEvent: Sendable, Hashable {
    /// Output bytes as they came: not decoded (a UTF-8 character can be
    /// split between two), never stored.
    case output(Data)
    /// The last event of the stream.
    case ended(TerminalEnd)
}

/// One attach of a terminal, as the app names it: unique for the engine's
/// lifetime and never reused, across sockets too (the wire's channel numbers
/// start again at 1 on every socket). Once its attach has ended, input and
/// detach for it go nowhere.
public struct TerminalChannel: Hashable, Sendable, CustomStringConvertible {
    let id: UInt64
    public var description: String { "terminal-channel-\(id)" }
}

/// An attached terminal channel (``SyncEngine/openTerminal(threadID:terminalID:cols:rows:)``).
public struct TerminalHandle: Sendable {
    /// This attach (pass it to `sendInput`, `resizeTerminal`,
    /// `detachTerminal`).
    public let channel: TerminalChannel
    /// The terminal (`agent`, `u1`, …): attach to it again with this.
    public let terminalID: String
    public let cols: Int
    public let rows: Int
    public let threadID: UUIDString
    /// Output from the attach on (the scrollback first), then the end. Read
    /// it once, by one reader. Nothing is lost between `term.attached` and
    /// the first read: it is buffered, up to 4 MiB unread. A reader that stops
    /// (its task cancelled, or the stream let go) detaches the channel.
    public let output: AsyncStream<TerminalEvent>
}

/// The buffer between the socket and a channel's reader: output in order,
/// then one end; at most `limit` unread output bytes.
final class TerminalBuffer: Sendable {
    private struct State {
        var events: [TerminalEvent] = []
        var bytes = 0
        var ended = false
        var waiter: CheckedContinuation<TerminalEvent?, Never>?
        var waiterID = 0
        var nextID = 0
    }

    private let state = Mutex(State())
    let limit: Int

    init(limit: Int) {
        self.limit = limit
    }

    /// Buffer output; false (nothing buffered) when the reader is more than
    /// `limit` bytes behind.
    func push(_ data: Data) -> Bool {
        let (accepted, waiter) = state.withLock { s -> (Bool, CheckedContinuation<TerminalEvent?, Never>?) in
            guard !s.ended else { return (true, nil) }
            if let w = s.waiter {
                s.waiter = nil
                return (true, w)
            }
            guard s.bytes + data.count <= limit else { return (false, nil) }
            s.events.append(.output(data))
            s.bytes += data.count
            return (true, nil)
        }
        waiter?.resume(returning: .output(data))
        return accepted
    }

    /// End the stream after what is buffered (once).
    func finish(_ end: TerminalEnd) {
        let waiter = state.withLock { s -> CheckedContinuation<TerminalEvent?, Never>? in
            guard !s.ended else { return nil }
            s.ended = true
            if let w = s.waiter {
                s.waiter = nil
                return w
            }
            s.events.append(.ended(end))
            return nil
        }
        waiter?.resume(returning: .ended(end))
    }

    /// The next event; `nil` once the end was read (or the reader cancelled).
    func next() async -> TerminalEvent? {
        let id = state.withLock { s in
            s.nextID += 1
            return s.nextID
        }
        return await withTaskCancellationHandler {
            await withCheckedContinuation { (c: CheckedContinuation<TerminalEvent?, Never>) in
                let cancelled = Task.isCancelled
                let ready = state.withLock { s -> TerminalEvent?? in
                    if !s.events.isEmpty {
                        let e = s.events.removeFirst()
                        if case .output(let d) = e { s.bytes -= d.count }
                        return .some(e)
                    }
                    // Ended, a reader already cancelled (its cancel handler
                    // may have run before this), or a second reader: no more.
                    if s.ended || cancelled || s.waiter != nil { return .some(nil) }
                    s.waiter = c
                    s.waiterID = id
                    return .none
                }
                if let ready { c.resume(returning: ready) }
            }
        } onCancel: {
            let w = state.withLock { s -> CheckedContinuation<TerminalEvent?, Never>? in
                guard s.waiterID == id, let w = s.waiter else { return nil }
                s.waiter = nil
                return w
            }
            w?.resume(returning: nil)
        }
    }

    /// The reader's stream. `readerGone` is called (once or more) when its
    /// iteration is cancelled or the stream is let go.
    func stream(readerGone: @escaping @Sendable () -> Void) -> AsyncStream<TerminalEvent> {
        let lease = ReaderLease(readerGone)
        return AsyncStream(
            unfolding: { [self, lease] in
                _ = lease
                return await self.next()
            }, onCancel: readerGone)
    }

    /// Drop what is buffered (nobody will read it) and end.
    func discard() {
        let waiter = state.withLock { s -> CheckedContinuation<TerminalEvent?, Never>? in
            s.events.removeAll()
            s.bytes = 0
            s.ended = true
            defer { s.waiter = nil }
            return s.waiter
        }
        waiter?.resume(returning: nil)
    }

    var isEnded: Bool { state.withLock { $0.ended } }
    var bufferedBytes: Int { state.withLock { $0.bytes } }
}

/// Calls back when the stream that holds it is let go.
final class ReaderLease: Sendable {
    let gone: @Sendable () -> Void
    init(_ gone: @escaping @Sendable () -> Void) { self.gone = gone }
    deinit { gone() }
}

extension ErrorCode {
    /// A terminal was asked for while the socket is not open (and ready).
    public static let clientNotConnected: Self = "client.not_connected"
}

// MARK: - The engine's terminal channels

extension SyncEngine {
    /// Attach a terminal of `threadID`: with `terminalID` to that one
    /// (`agent` is the agent's), without it to a new user terminal. Sends
    /// `term.open` once and waits for `term.attached`, up to
    /// ``EngineOptions/terminalOpenTimeout``. Opening wakes a sleeping
    /// thread; with `wake` false a thread that is not active or waking is
    /// refused at once with `thread_not_active` and left asleep.
    ///
    /// Throws ``APIError`` with the contract's code (`terminal_not_found`,
    /// `terminal_limit`, `invalid_request`, `thread_not_active`,
    /// `thread_not_found`, `unavailable`), `unavailable` after the timeout,
    /// `client.not_connected` at once when the socket is not open, and
    /// `client.network` when it closes first. Never sent again by the engine:
    /// a `term.open` without `terminalID` makes a terminal each time, so after
    /// a lost answer attach to the one `terminal.opened` announced.
    public func openTerminal(
        threadID: UUIDString, terminalID: String?, cols: Int, rows: Int, wake: Bool = true
    ) async throws -> TerminalHandle {
        try Self.checkSize(cols: cols, rows: rows)
        try Task.checkCancellation()
        guard readySeen, conn != nil else {
            throw APIError(status: 0, code: .clientNotConnected, message: "Not connected: the terminal cannot open now.")
        }
        let reqID = newLowercasedUUID()
        let connection = connID
        let open = TermOpen(
            threadID: threadID, terminalID: terminalID, cols: cols, rows: rows, reqID: reqID, noWake: !wake)
        let timeout = options.terminalOpenTimeout
        let clock = clock
        let (attached, token, buffer) = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation {
                (c: CheckedContinuation<(TermAttached, TerminalChannel, TerminalBuffer), any Error>) in
                guard !Task.isCancelled else {
                    c.resume(throwing: CancellationError())
                    return
                }
                let timer = Task {
                    do { try await clock.sleep(for: timeout) } catch { return }
                    self.terminalOpenFailed(
                        reqID: reqID,
                        APIError(status: 0, code: .unavailable, message: "The terminal did not open in time."))
                }
                pendingOpens[reqID] = PendingOpen(connection: connection, continuation: c, timeout: timer)
                sendOp(.termOpen(open))
            }
        } onCancel: {
            // Given up: stop waiting now; an attach that still comes is let go.
            Task { await self.terminalOpenFailed(reqID: reqID, CancellationError()) }
        }
        let output = buffer.stream { [weak self] in
            Task { await self?.readerGone(token) }
        }
        return TerminalHandle(
            channel: token, terminalID: attached.terminalID, cols: attached.cols, rows: attached.rows,
            threadID: attached.threadID, output: output)
    }

    /// Type into a held channel: frames of at most 64 KiB. Dropped when the
    /// channel is not held (or the socket is gone).
    public func sendInput(channel: TerminalChannel, _ data: Data) {
        guard !data.isEmpty, let wire = wireChannels[channel], readySeen, let conn else { return }
        for frame in TermFrame.inputFrames(channel: wire, data: data) { conn.send(data: frame.encode()) }
    }

    /// Resize a held channel (`cols` 2 to 500, `rows` 1 to 200, checked
    /// here; throws `invalid_request` otherwise). The last attach to resize
    /// wins.
    public func resizeTerminal(channel: TerminalChannel, cols: Int, rows: Int) throws {
        try Self.checkSize(cols: cols, rows: rows)
        guard let wire = wireChannels[channel] else { return }
        sendOp(.termResize(TermResize(channel: wire, cols: cols, rows: rows)))
    }

    /// Leave a channel. Its stream ends with `.detached` when the server's
    /// `term.closed` comes, or at once when the socket is gone.
    public func detachTerminal(channel: TerminalChannel) {
        guard let wire = wireChannels[channel], let held = channels[wire] else { return }
        guard readySeen, conn != nil else {
            release(wire)
            held.buffer.finish(.detached)
            return
        }
        sendOp(.termDetach(TermDetach(channel: wire)))
    }

    /// The reader stopped (cancelled, or let the stream go): detach now and
    /// free what was buffered for it.
    func readerGone(_ token: TerminalChannel) {
        guard let wire = wireChannels[token], let held = channels[wire] else { return }
        release(wire)
        held.buffer.discard()
        sendOp(.termDetach(TermDetach(channel: wire)))
    }

    /// Forget a wire channel and its token.
    private func release(_ wire: UInt16) {
        if let held = channels.removeValue(forKey: wire) { wireChannels[held.token] = nil }
    }

    static func checkSize(cols: Int, rows: Int) throws {
        guard (2...500).contains(cols), (1...200).contains(rows) else {
            throw APIError(
                status: 0, code: .invalidRequest, message: "A terminal is 2 to 500 columns and 1 to 200 rows.")
        }
    }

    // MARK: Hooks

    func onTermAttached(_ attached: TermAttached) {
        guard let pending = pendingOpens.removeValue(forKey: attached.reqID) else {
            // An attach nobody waits for (its open timed out): let it go.
            sendOp(.termDetach(TermDetach(channel: attached.channel)))
            return
        }
        pending.timeout.cancel()
        let buffer = TerminalBuffer(limit: options.terminalBufferLimit)
        terminalTokens += 1
        let token = TerminalChannel(id: terminalTokens)
        // Held from now: output that follows is buffered until read.
        channels[attached.channel] = HeldChannel(
            threadID: attached.threadID, terminalID: attached.terminalID, token: token, buffer: buffer)
        wireChannels[token] = attached.channel
        pending.continuation.resume(returning: (attached, token, buffer))
    }

    func onTermClosed(_ closed: TermClosed) {
        guard let held = channels[closed.channel] else { return }
        release(closed.channel)
        held.buffer.finish(closed.exitCode.map { .exited(code: $0) } ?? .detached)
    }

    /// A binary frame: output for a held channel, else dropped. A reader
    /// too far behind is detached and its stream ends.
    func onTerminalFrame(_ bytes: Data) {
        guard let frame = try? TermFrame.decode(bytes), frame.kind == .output, let held = channels[frame.channel]
        else { return }
        if !held.buffer.push(frame.data) {
            release(frame.channel)
            sendOp(.termDetach(TermDetach(channel: frame.channel)))
            held.buffer.finish(.connectionLost)
        }
    }

    /// Fails a waiting `term.open` (an `error` op with its `req_id`, the
    /// timeout). Returns whether `reqID` was one.
    @discardableResult
    func terminalOpenFailed(reqID: String, _ error: any Error) -> Bool {
        guard let pending = pendingOpens.removeValue(forKey: reqID) else { return false }
        pending.timeout.cancel()
        pending.continuation.resume(throwing: error)
        return true
    }

    /// The socket is gone: every channel with it, and every open waiting on it.
    func terminalsLost() {
        let held = channels
        channels.removeAll()
        wireChannels.removeAll()
        for (_, h) in held { h.buffer.finish(.connectionLost) }
        let waiting = pendingOpens
        pendingOpens.removeAll()
        for (_, p) in waiting {
            p.timeout.cancel()
            p.continuation.resume(
                throwing: APIError(
                    status: 0, code: .clientNetwork, message: "The socket closed before the terminal attached."))
        }
    }
}

extension SyncEngine {
    /// Tests: the wire channel an attach has on the current socket.
    func wireChannel(of channel: TerminalChannel) -> UInt16? { wireChannels[channel] }
}
