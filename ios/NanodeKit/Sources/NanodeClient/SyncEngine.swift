import Foundation
import NanodeProto
import NanodeSync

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
    /// Events loaded into memory when a thread opens.
    public var openEventsLimit = 400
    /// Events per page of ``SyncEngine/loadOlder(_:)``.
    public var olderPageSize = 200
    /// Events per page after a `resync` (and for verify).
    public var resyncPageSize = 2000
    /// Past this many missing events a `resync` drops the thread's stored
    /// events and subscribes from the latest instead of paging.
    public var resyncDropThreshold: Int64 = 5000
    /// While a subscription replays, events are emitted in batches of up to
    /// this many (and at `caught_up`).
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

/// The engine: the port of client.rs's `Connection`, plus what a phone
/// needs (the store, the outbox, the thread list, presence).
///
/// One actor owns the socket. Everything the interface needs comes out of
/// ``updates``; it never talks to the network itself.
///
/// **Updates.** ``updates`` makes a new subscriber on every access; each
/// receives every update from then on, in order, unbuffered-dropping never.
/// A screen that subscribes late (or after a gap in listening) reads
/// ``currentThreads()`` and ``snapshot(threadID:)`` first. An
/// `eventsAppended` can then repeat events the snapshot already had: a
/// screen keeps events with a `seq` above the last it holds.
public actor SyncEngine {
    public nonisolated let config: ServerConfig
    public nonisolated let deviceID: String
    public nonisolated let store: Store
    public nonisolated let api: APIClient
    let auth: AuthSession
    let socket: any SocketTransport
    let clock: any EngineClock
    let options: EngineOptions

    private let hub = Broadcaster<EngineUpdate>()

    // Threads and open logs.
    private var threads: [UUIDString: NanodeThread] = [:]
    private var logs: [UUIDString: ThreadLog] = [:]
    private var openOrder: [UUIDString] = []
    private var listInFlight = false
    private var addedDuringList: Set<UUIDString> = []

    // The outbox.
    private enum Inflight: Equatable {
        case socket(connection: Int, attempt: Int)
        case http
        case create
    }
    private var outbox: [OutboxRow] = []
    private var inflight: [String: Inflight] = [:]
    private var notBefore: [String: Duration] = [:]
    private var failures: [String: Int] = [:]
    private var renamed: Set<String> = []
    private var sendAttempt = 0
    private var ackTimers: [String: Task<Void, Never>] = [:]
    private var outboxRetry: (at: Duration, task: Task<Void, Never>)?

    // Lifecycle.
    private var started = false
    private var foreground = true
    private var visibleThread: UUIDString?
    private var replacedHold = false
    private var refused = false
    private var ended: SessionEndReason?
    private var state: ConnectionState = .idle
    private var loopTask: Task<Void, Never>?
    private var loopGeneration = 0
    private var authListener: Task<Void, Never>?

    // Terminal channels of the current socket, and `term.open`s out.
    struct HeldChannel {
        let threadID: UUIDString
        let terminalID: String
        let token: TerminalChannel
        let buffer: TerminalBuffer
    }
    struct PendingOpen {
        let connection: Int
        let continuation: CheckedContinuation<(TermAttached, TerminalChannel, TerminalBuffer), any Error>
        let timeout: Task<Void, Never>
    }
    /// By wire channel (this socket's), and the app's tokens to them.
    var channels: [UInt16: HeldChannel] = [:]
    var wireChannels: [TerminalChannel: UInt16] = [:]
    /// Tokens handed out so far (never reused).
    var terminalTokens: UInt64 = 0
    var pendingOpens: [String: PendingOpen] = [:]

    // The current socket.
    var conn: (any SocketConnection)?
    var connID = 0
    /// `ready` received on the current socket: ops may be sent.
    var readySeen = false
    /// The opening steps are done: subscribe and send the outbox.
    private var live = false
    private var lastHeard: Duration = .zero
    private var connectionTimers: [Task<Void, Never>] = []
    private var refreshTimer: Task<Void, Never>?
    private var pingCounter: Int64 = 0

    // Per thread.
    private var resyncing: Set<UUIDString> = []
    /// Resubscriptions since the thread's last good `caught_up` (gaps,
    /// failed resync pages, `rate_limited`): each one after the first waits.
    private var subscribeFailures: [UUIDString: Int] = [:]
    private var resubscribeTimers: [UUIDString: Task<Void, Never>] = [:]
    private var listTask: Task<Void, Never>?
    /// Thread-list reads started so far, and the number of the one out.
    private var listSerial = 0
    private var listTaskSerial = 0
    private var removedDuringList: Set<UUIDString> = []
    /// A 4403 was answered by a working `GET /v1/me`: reconnect once.
    private var forbiddenRetried = false
    private var readOut: [UUIDString: Int64] = [:]
    private var loadingOlder: Set<UUIDString> = []
    private var pendingAppend: [UUIDString: [Event]] = [:]
    private var dirty: [UUIDString: Set<HeldKey>] = [:]
    private var streamingFlush: [UUIDString: Task<Void, Never>] = [:]
    private var lastStreamingEmit: [UUIDString: Duration] = [:]
    private var pendingRead: [UUIDString: Int64] = [:]
    private var readInFlight: Set<UUIDString> = []
    private var readSent: [UUIDString: Int64] = [:]
    private var autoOlder: Set<UUIDString> = []

    /// Text frames that did not decode (dropped, never fatal).
    public private(set) var droppedFrames = 0

    public init(
        config: ServerConfig, auth: AuthSession, api: APIClient, store: Store, deviceID: String,
        socket: any SocketTransport = URLSessionSocketTransport(), clock: any EngineClock = SystemClock(),
        options: EngineOptions = EngineOptions()
    ) {
        self.config = config
        self.auth = auth
        self.api = api
        self.store = store
        self.deviceID = deviceID
        self.socket = socket
        self.clock = clock
        self.options = options
    }

    /// A new subscriber to everything the engine reports from now on.
    public nonisolated var updates: AsyncStream<EngineUpdate> { hub.stream() }

    /// The socket's state now.
    public var connectionState: ConnectionState { state }

    // MARK: - Lifecycle

    /// Load the stored threads and outbox, then connect (while in the
    /// foreground) and keep connected.
    public func start() {
        guard !started, ended == nil else { return }
        started = true
        forbiddenRetried = false
        do {
            for row in try store.threads() {
                if let thread = row.thread, thread.state != .deleting { threads[row.id] = thread }
            }
            let (rows, skipped) = try store.outboxRowsReporting()
            outbox = rows
            for id in skipped {
                emit(
                    .failure(
                        context: "store.outbox",
                        .store(StoreError.corrupt("outbox row \(id.isEmpty ? "?" : id)"))))
            }
        } catch {
            emit(.failure(context: "store.load", .store(error)))
        }
        let events = auth.events
        authListener = Task { [weak self] in
            for await event in events {
                guard let self else { return }
                await self.onAuth(event)
            }
        }
        emitThreads()
        for tid in Set(outbox.map(\.threadID)) { emitOutbox(tid) }
        connectIfWanted()
        pumpOutbox()
    }

    /// Close the socket (1000) and stop every timer. ``start()`` again
    /// to resume.
    public func stop() {
        guard started else { return }
        started = false
        stopLoop(code: CloseCode.normal)
        authListener?.cancel()
        authListener = nil
        for (_, t) in ackTimers { t.cancel() }
        ackTimers.removeAll()
        for (_, t) in streamingFlush { t.cancel() }
        streamingFlush.removeAll()
        outboxRetry?.task.cancel()
        outboxRetry = nil
        for (id, how) in inflight where how != .create && how != .http {
            inflight[id] = nil
            setRowState(id, .pending)
        }
        if ended == nil { setState(.idle) }
    }

    /// The app moved to the foreground or the background. Going to the
    /// background sends `presence` background, then closes with 1000; coming
    /// back reconnects (also after a 4409).
    public func setForeground(_ isForeground: Bool) {
        if isForeground {
            foreground = true
            replacedHold = false
            // Coming to the foreground connects at once, counting from zero,
            // even if a reconnect was backing off.
            if case .waiting = state { stopLoop(code: CloseCode.normal) }
            forbiddenRetried = false
            connectIfWanted()
        } else {
            guard foreground else { return }
            foreground = false
            sendOp(.presence(Presence(state: .background)))
            stopLoop(code: CloseCode.normal)
            if ended == nil { setState(.idle) }
            pumpOutbox()
        }
    }

    /// The thread on screen, for `presence` (pushes for it are skipped).
    public func setVisibleThread(_ threadID: UUIDString?) {
        visibleThread = threadID
        if foreground { sendOp(.presence(Presence(state: .foreground, threadID: threadID))) }
    }

    private func connectIfWanted() {
        guard started, ended == nil, foreground, !replacedHold, !refused, loopTask == nil else { return }
        loopGeneration += 1
        let generation = loopGeneration
        setState(.connecting)
        loopTask = Task { await self.connectionLoop(generation) }
    }

    private func stopLoop(code: Int) {
        loopGeneration += 1
        loopTask?.cancel()
        loopTask = nil
        if let conn { conn.close(code: code) }
        teardownConnection()
    }

    private func endSession(_ reason: SessionEndReason) {
        guard ended == nil else { return }
        ended = reason
        stop()
        setState(.signedOut)
        emit(.sessionEnded(reason))
    }

    private func onAuth(_ event: AuthEvent) {
        switch event {
        case .ended(let reason):
            endSession(reason)
        case .refreshed:
            // Give the socket the new token, then schedule the next.
            if readySeen {
                Task {
                    if let token = try? await self.auth.accessToken() { self.sendOp(.auth(Auth(token: token))) }
                }
            }
            scheduleRefreshTimer()
        }
    }

    // MARK: - The connection loop

    /// The delay before reconnect attempt `n` (from 0): exponential from
    /// `start`, capped at `max`, less a random part of up to a half
    /// (client.rs's `backoff`).
    public static func backoff(_ n: Int, start: Duration = .milliseconds(500), max: Duration = .seconds(15))
        -> Duration
    {
        let full = Swift.min(start * (1 << Swift.min(n, 16)), max)
        let jitter = Double(Int.random(in: 0..<1000)) / 2000
        return full * (1 - jitter)
    }

    private func backoff(_ n: Int) -> Duration {
        Self.backoff(n, start: options.backoffStart, max: options.backoffMax)
    }

    private func connectionLoop(_ generation: Int) async {
        var failures = 0
        var unauthorized = 0
        while generation == loopGeneration && !Task.isCancelled {
            setState(.connecting)
            var code = SocketClosed.abnormal
            do {
                let token = try await auth.accessToken()
                guard generation == loopGeneration else { return }
                guard let url = config.socketURL(deviceID: deviceID) else {
                    refuse(code: CloseCode.badRequest)
                    return
                }
                let connection = try await socket.connect(url: url, headers: ["Authorization": "Bearer \(token.value)"])
                guard generation == loopGeneration else {
                    connection.close(code: CloseCode.normal)
                    return
                }
                let (closed, reachedReady, lasted) = await run(connection, generation: generation)
                // Whoever ended it, release it (its URLSession and delegate).
                connection.close(code: CloseCode.normal)
                code = closed
                // Only a socket that reached `ready` and then stayed up starts
                // the counts again: one closed right after every `ready`
                // (any code, 4401 and 4403 included) keeps backing off.
                if reachedReady && lasted >= options.silenceLimit {
                    failures = 0
                    unauthorized = 0
                    forbiddenRetried = false
                }
            } catch AuthError.notSignedIn {
                endSession(.signInAgain)
                return
            } catch AuthError.sessionEnded(let reason) {
                endSession(reason)
                return
            } catch let closed as SocketClosed {
                code = closed.code
            } catch {
                code = SocketClosed.abnormal
            }
            guard generation == loopGeneration else { return }
            teardownConnection()
            switch code {
            case CloseCode.replaced:
                replacedHold = true
                loopTask = nil
                setState(.replaced)
                pumpOutbox()
                return
            case CloseCode.badRequest:
                refuse(code: code)
                return
            case CloseCode.accountDeleting:
                if forbiddenRetried {
                    loopTask = nil
                    await auth.end(.notAllowed)
                    endSession(.notAllowed)
                    return
                }
                guard await forbidden() else {
                    loopTask = nil
                    return
                }
                // `GET /v1/me` answered: reconnect once, after the backoff.
                forbiddenRetried = true
            case CloseCode.unauthorized:
                unauthorized += 1
                if unauthorized >= 3 {
                    loopTask = nil
                    await auth.end(.signInAgain)
                    endSession(.signInAgain)
                    return
                }
                do {
                    try await auth.forceRefresh()
                    continue
                } catch AuthError.sessionEnded(let reason) {
                    endSession(reason)
                    return
                } catch AuthError.notSignedIn {
                    endSession(.signInAgain)
                    return
                } catch {
                    // The network: back off like any other loss.
                }
            case CloseCode.tooManyConnections:
                failures = Swift.max(failures, 5)
            default:
                unauthorized = 0
            }
            guard generation == loopGeneration else { return }
            let delay = backoff(failures)
            failures += 1
            setState(.waiting(attempt: failures, delay: delay))
            pumpOutbox()
            do {
                try await clock.sleep(for: delay)
            } catch {
                return
            }
        }
    }

    private func refuse(code: Int) {
        refused = true
        loopTask = nil
        setState(.refused(closeCode: code))
        emit(
            .failure(
                context: "socket",
                APIError(
                    status: 0, code: .clientSocketRefused,
                    message: "The control plane refused the socket request (\(code)).")))
    }

    /// 4403: ask `GET /v1/me` to tell which, then end the session: 403
    /// `not_allowed` and 409 `account_deleting` decide; no answer, 429 or 5xx
    /// asks again (three tries, with backoff); anything else, or no decision
    /// in three, ends it as signed out (the cache is wiped: the account may
    /// be going). Returns true when `/v1/me` answered 200, which contradicts the
    /// 4403: the caller reconnects once.
    private func forbidden() async -> Bool {
        var reason = SessionEndReason.signedOut
        for attempt in 0..<3 {
            do {
                _ = try await api.me()
                return true
            } catch let error as APIError {
                if error.code == .notAllowed {
                    reason = .notAllowed
                    break
                }
                if error.code == .accountDeleting {
                    reason = .accountDeleting
                    break
                }
                // No answer, 429 or 5xx: ask again (within the bound).
                // Anything else cannot tell: signed out (which wipes).
                let retryable =
                    (error.status == 0 && error.code != .clientSignedOut) || error.status == 429
                    || error.status >= 500
                guard retryable, attempt < 2 else { break }
                let wait = Swift.min(error.retryAfter ?? backoff(attempt), APIClient.maxRetryAfter)
                do { try await clock.sleep(for: wait) } catch { return false }
            } catch {
                break
            }
        }
        await auth.end(reason)
        endSession(reason)
        return false
    }

    /// One socket, from `ready` to its close: the close code, whether
    /// `ready` came (also when the watchdog or a store failure ended it),
    /// and how long it lasted after `ready`.
    private func run(_ connection: any SocketConnection, generation: Int) async -> (Int, Bool, Duration) {
        connID += 1
        let id = connID
        conn = connection
        readySeen = false
        live = false
        lastHeard = clock.uptime()
        startConnectionTimers(id)
        var readyAt: Duration?
        func result(_ code: Int) -> (Int, Bool, Duration) {
            (code, readyAt != nil, readyAt.map { clock.uptime() - $0 } ?? .zero)
        }
        while true {
            let frame: SocketFrame
            do {
                frame = try await connection.receive()
            } catch let closed as SocketClosed {
                return result(closed.code)
            } catch {
                return result(SocketClosed.abnormal)
            }
            guard id == connID, generation == loopGeneration else { return result(CloseCode.normal) }
            lastHeard = clock.uptime()
            switch frame {
            case .binary(let data):
                onTerminalFrame(data)
            case .text(let text):
                guard let message = try? ServerMessage(jsonString: text) else {
                    droppedFrames += 1
                    continue
                }
                if !readySeen {
                    // `ready` first; anything before it is dropped.
                    guard case .ready = message else {
                        droppedFrames += 1
                        continue
                    }
                    readySeen = true
                    readyAt = clock.uptime()
                    // Frames keep being read while the list loads, so a slow
                    // read cannot starve the silence watchdog.
                    sendOp(.presence(Presence(state: .foreground, threadID: visibleThread)))
                    let floor = listSerial
                    Task { await self.opening(id, listNewerThan: floor) }
                    continue
                }
                await handle(message, raw: text, connection: id)
            }
        }
    }

    private func teardownConnection() {
        terminalsLost()
        conn = nil
        readySeen = false
        live = false
        for t in connectionTimers { t.cancel() }
        connectionTimers.removeAll()
        refreshTimer?.cancel()
        refreshTimer = nil
        for (_, t) in resubscribeTimers { t.cancel() }
        resubscribeTimers.removeAll()
        for tid in logs.keys {
            flushAppend(tid)
            logs[tid]?.disconnected()
        }
        // A send with no ack goes again after the next `ready`.
        for (id, how) in inflight {
            if case .socket = how {
                inflight[id] = nil
                ackTimers.removeValue(forKey: id)?.cancel()
                setRowState(id, .pending)
            }
        }
    }

    private func startConnectionTimers(_ id: Int) {
        let ping = options.pingInterval
        let silence = options.silenceLimit
        let clock = clock
        connectionTimers.append(
            Task {
                while !Task.isCancelled {
                    do { try await clock.sleep(for: ping) } catch { return }
                    guard self.connID == id else { return }
                    self.pingCounter += 1
                    self.sendOp(.ping(Ping(t: .int(self.pingCounter))))
                }
            })
        connectionTimers.append(
            Task {
                while !Task.isCancelled {
                    guard self.connID == id, let conn = self.conn else { return }
                    let quiet = clock.uptime() - self.lastHeard
                    if quiet >= silence {
                        // Lost: close it; the loop reconnects.
                        conn.close(code: CloseCode.normal)
                        self.connectionLost(id)
                        return
                    }
                    do { try await clock.sleep(for: silence - quiet) } catch { return }
                }
            })
    }

    /// The watchdog gave up on socket `id`: end its read loop now (a closed
    /// URLSession task can take a while to fail its read).
    private func connectionLost(_ id: Int) {
        guard id == connID else { return }
        connID += 1
        // Nothing more goes out on it; the loop tears down the rest too.
        teardownConnection()
    }

    private func scheduleRefreshTimer() {
        refreshTimer?.cancel()
        refreshTimer = nil
        guard conn != nil else { return }
        let clock = clock
        let auth = auth
        refreshTimer = Task {
            guard let expiresAt = await auth.expiresAt else { return }
            // A minute before expiry, or halfway for a short-lived token.
            let left = Swift.max(0, expiresAt - clock.unixSeconds())
            let delay = Swift.max(left - AuthSession.refreshMargin, left / 2)
            do { try await clock.sleep(for: .seconds(delay)) } catch { return }
            do {
                // `refreshed` sends `auth` and schedules the next.
                try await auth.forceRefresh()
            } catch {
                guard !Task.isCancelled else { return }
                try? await clock.sleep(for: .seconds(30))
                guard !Task.isCancelled else { return }
                self.scheduleRefreshTimer()
            }
        }
    }

    /// After `ready` (and its `presence`): `GET /v1/threads`, then one
    /// `subscribe` per open thread, then the outbox.
    private func opening(_ id: Int, listNewerThan floor: Int) async {
        await refreshThreadList(newerThan: floor)
        guard id == connID, conn != nil else { return }
        live = true
        setState(.connected)
        for tid in openOrder where logs[tid] != nil && !resyncing.contains(tid) && !isPendingCreate(tid) {
            subscribe(tid)
        }
        scheduleRefreshTimer()
        pumpOutbox()
    }

    func sendOp(_ message: ClientMessage) {
        guard readySeen, let conn, let text = try? message.jsonString() else { return }
        conn.send(text: text)
    }

    /// Subscribe again after a gap, a failed resync or `rate_limited`. The
    /// first since the last good `caught_up` goes at once (unless `always`
    /// waits); each later one waits `backoff(n)`, so none can loop.
    private func resubscribe(_ tid: UUIDString, always: Bool = false, atLeast: Duration = .zero) {
        guard resubscribeTimers[tid] == nil, logs[tid] != nil else { return }
        let n = subscribeFailures[tid, default: 0]
        subscribeFailures[tid] = n + 1
        let wait = Swift.max(atLeast, (n == 0 && !always) ? .zero : backoff(always ? n : n - 1))
        guard wait > .zero else {
            subscribe(tid)
            return
        }
        let clock = clock
        resubscribeTimers[tid] = Task {
            do { try await clock.sleep(for: wait) } catch { return }
            self.resubscribeTimers[tid] = nil
            self.subscribe(tid)
        }
    }

    private func subscribe(_ tid: UUIDString) {
        guard live, conn != nil, resubscribeTimers[tid] == nil, var log = logs[tid] else { return }
        let message = log.subscribeMessage()
        logs[tid] = log
        sendOp(message)
    }

    // MARK: - Server messages

    private func handle(_ message: ServerMessage, raw: String, connection id: Int) async {
        switch message {
        case .ready:
            break
        case .baseline(let baseline):
            guard var log = logs[baseline.threadID] else { return }
            log.onBaseline(baseline)
            logs[baseline.threadID] = log
            if applyServerThread(baseline.thread, raw: Self.rawThread(raw)) { emitThreads() }
        case .event(let event):
            onEvent(event)
        case .caughtUp(let caughtUp):
            onCaughtUp(caughtUp)
        case .resync(let resync):
            onResync(resync, connection: id)
        case .delta(let delta):
            onDelta(delta)
        case .threadPatch(let patch):
            onPatch(patch, raw: raw)
        case .ack(let ack):
            onAck(ack)
        case .error(let error):
            onServerError(error)
        case .termAttached(let attached):
            onTermAttached(attached)
        case .termClosed(let closed):
            onTermClosed(closed)
        case .authOK, .pong, .unknown:
            break
        }
    }

    /// The `thread` object of a `baseline` or `thread.patch` as received.
    private static func rawThread(_ raw: String) -> Data? {
        guard let value = try? JSONValue(data: Data(raw.utf8)), let thread = value.objectValue?["thread"] else {
            return nil
        }
        return try? thread.jsonData()
    }

    private func onEvent(_ event: Event) {
        let tid = event.threadID
        guard var log = logs[tid] else { return }
        let before = log
        switch log.onEvent(event) {
        case .applied:
            do {
                try store.apply(event: event, lastApplied: event.seq)
            } catch {
                // Not stored, so not applied: replay it from the server.
                logs[tid] = before
                emit(.failure(context: "store.apply", .store(error)))
                conn?.close(code: CloseCode.normal)
                connectionLost(connID)
                return
            }
            logs[tid] = log
            if event.type == "item.completed", case .itemCompleted(let item) = event.body {
                dirty[tid] = dirty[tid]?.filter { $0.itemID != item.id }
            }
            if log.phase == .replaying {
                pendingAppend[tid, default: []].append(event)
                if pendingAppend[tid, default: []].count >= options.replayBatch { flushAppend(tid) }
            } else {
                flushAppend(tid)
                emit(.eventsAppended(threadID: tid, events: [event]))
            }
            if Self.liveTypes.contains(event.type) { emitLive(tid, log) }
        case .gap:
            logs[tid] = log
            flushAppend(tid)
            resubscribe(tid)
        case .duplicate, .ignored:
            logs[tid] = log
        }
    }

    /// The event types that change what ``EngineUpdate/live(threadID:terminals:desktop:tasks:)`` carries.
    private static let liveTypes: Set<String> = [
        "terminal.opened", "terminal.closed", "desktop.state", "task.started", "task.ended",
    ]

    private func emitLive(_ tid: UUIDString, _ log: ThreadLog) {
        emit(.live(threadID: tid, terminals: log.terminals, desktop: log.desktop, tasks: log.tasks))
    }

    private func flushAppend(_ tid: UUIDString) {
        guard let events = pendingAppend.removeValue(forKey: tid), !events.isEmpty else { return }
        emit(.eventsAppended(threadID: tid, events: events))
    }

    private func onCaughtUp(_ caughtUp: CaughtUp) {
        let tid = caughtUp.threadID
        // While a new `subscribe` is out (or about to go), a `caught_up` is
        // the old subscription's: the new one sends its own.
        guard var log = logs[tid], log.phase != .subscribing, resubscribeTimers[tid] == nil else { return }
        let outcome = log.onCaughtUp(caughtUp)
        logs[tid] = log
        flushAppend(tid)
        if case .gap = outcome {
            resubscribe(tid)
            return
        }
        subscribeFailures[tid] = nil
        emitLive(tid, log)
        dirty[tid] = Set(log.heldTexts.keys)
        flushStreaming(tid)
        // A thread opened with nothing stored: fetch its newest page.
        if log.events.isEmpty, let last = log.lastApplied, last > 0, !autoOlder.contains(tid) {
            autoOlder.insert(tid)
            Task { await self.loadOlder(tid) }
        }
    }

    private func onDelta(_ delta: Delta) {
        let tid = delta.threadID
        guard var log = logs[tid] else { return }
        let outcome = log.onDelta(delta)
        logs[tid] = log
        switch outcome {
        case .appended, .rewound:
            dirty[tid, default: []].insert(HeldKey(itemID: delta.itemID, kind: delta.kind))
            scheduleStreaming(tid)
        case .gap, .ignored:
            break
        }
    }

    private func scheduleStreaming(_ tid: UUIDString) {
        guard streamingFlush[tid] == nil else { return }
        let interval = options.streamingInterval
        let now = clock.uptime()
        let wait = (lastStreamingEmit[tid].map { $0 + interval } ?? now) - now
        guard interval > .zero, wait > .zero else {
            flushStreaming(tid)
            return
        }
        let clock = clock
        streamingFlush[tid] = Task {
            do { try await clock.sleep(for: wait) } catch { return }
            self.flushStreaming(tid)
        }
    }

    private func flushStreaming(_ tid: UUIDString) {
        streamingFlush.removeValue(forKey: tid)?.cancel()
        guard let keys = dirty.removeValue(forKey: tid), let log = logs[tid] else { return }
        for key in keys.sorted(by: { ($0.itemID, $0.kind.rawValue) < ($1.itemID, $1.kind.rawValue) }) {
            guard let held = log.held(itemID: key.itemID, kind: key.kind) else { continue }
            lastStreamingEmit[tid] = clock.uptime()
            emit(
                .streaming(
                    threadID: tid, StreamingText(itemID: key.itemID, kind: key.kind, text: held.text, base: held.base)))
        }
    }

    private func onResync(_ resync: Resync, connection id: Int) {
        let tid = resync.threadID
        guard var log = logs[tid] else { return }
        let plan = log.onResync(resync)
        logs[tid] = log
        flushAppend(tid)
        if plan.missing > options.resyncDropThreshold {
            // Too many to fetch: start again from the latest event.
            log.resetToLatest()
            logs[tid] = log
            do { try store.dropEvents(tid) } catch { emit(.failure(context: "store.drop", .store(error))) }
            autoOlder.remove(tid)
            if let snapshot = snapshotOf(tid) { emit(.threadOpened(snapshot)) }
            subscribe(tid)
            return
        }
        resyncing.insert(tid)
        Task { await self.pageResync(tid, lastSeq: plan.lastSeq) }
    }

    /// After `resync`: page `GET …/events?after_seq=` up to `lastSeq`,
    /// applying (and storing) each page, then subscribe again.
    private func pageResync(_ tid: UUIDString, lastSeq: Int64) async {
        let start = logs[tid]?.lastApplied
        var failed = false
        defer {
            resyncing.remove(tid)
            // A failed page, or one that moved nothing, waits before the
            // next subscribe (which would answer `resync` again at once).
            if failed || logs[tid]?.lastApplied == start {
                resubscribe(tid, always: true)
            } else {
                subscribe(tid)
            }
        }
        while true {
            guard let after = logs[tid].map({ $0.lastApplied ?? 0 }), after < lastSeq else { return }
            let page: EventsPage
            do {
                page = try await api.events(tid, .after(after, limit: options.resyncPageSize))
            } catch let error as APIError {
                emit(.failure(context: "events.resync", error))
                failed = true
                return
            } catch {
                failed = true
                return
            }
            guard var log = logs[tid], !page.events.isEmpty else { return }
            let before = log
            let result = log.applyPage(page.events)
            if !result.applied.isEmpty {
                do {
                    try store.apply(events: result.applied, threadID: tid)
                } catch {
                    logs[tid] = before
                    emit(.failure(context: "store.apply", .store(error)))
                    failed = true
                    return
                }
                logs[tid] = log
                emit(.eventsAppended(threadID: tid, events: result.applied))
            }
            if result.gap != nil || result.positionUnknown || result.applied.isEmpty { return }
        }
    }

    private func onPatch(_ patch: ThreadPatch, raw: String) {
        switch patch {
        case .full(let thread):
            if var log = logs[thread.id] {
                _ = log.apply(patch: patch)
                logs[thread.id] = log
            }
            if applyServerThread(thread, raw: Self.rawThread(raw)) { emitThreads() }
        case .deleted(let tid, _):
            removeThread(tid)
        }
    }

    private func onAck(_ ack: Ack) {
        guard let row = outbox.first(where: { $0.clientMsgID == ack.clientMsgID }) else { return }
        removeRow(row.clientMsgID)
        emitOutbox(row.threadID)
        // The thread's next message may go now.
        pumpOutbox()
    }

    private func onServerError(_ error: ServerError) {
        let apiError = APIError(status: error.code.httpStatus ?? 0, code: error.code, message: error.message)
        guard let ref = error.ref else {
            emit(.failure(context: "socket", apiError))
            return
        }
        if terminalOpenFailed(reqID: ref, apiError) { return }
        if let row = outbox.first(where: { $0.clientMsgID == ref }) {
            inflight[ref] = nil
            ackTimers.removeValue(forKey: ref)?.cancel()
            outboxFailed(row, apiError)
            return
        }
        if let tid = UUIDString(ref), logs[tid] != nil {
            if error.code == .threadNotFound || error.code == .threadDeleting {
                removeThread(tid)
            } else if !apiError.isPermanent {
                // `rate_limited`, `unavailable`, `internal`, an unknown code:
                // the subscription is not open; ask again after a wait.
                resubscribe(tid, atLeast: .seconds(1))
            } else {
                emit(.failure(context: "subscribe", apiError))
            }
            return
        }
        emit(.failure(context: "socket", apiError))
    }

    // MARK: - Threads

    /// Keep `thread` if its `rev` is higher than the one held (a `deleting`
    /// one is removed). Returns whether the list changed.
    @discardableResult
    private func applyServerThread(_ thread: NanodeThread, raw: Data?) -> Bool {
        if thread.state == .deleting {
            let known = threads[thread.id] != nil || logs[thread.id] != nil
            removeThread(thread.id, emitList: false)
            return known
        }
        if let held = threads[thread.id], held.rev >= thread.rev { return false }
        threads[thread.id] = thread
        if listInFlight { addedDuringList.insert(thread.id) }
        do {
            try store.upsertThread(thread, raw: raw)
        } catch {
            emit(.failure(context: "store.thread", .store(error)))
        }
        return true
    }

    /// `GET /v1/threads` (archived included), applied by `rev`; threads the
    /// server no longer lists are removed with their events (their outbox
    /// rows stay: only `thread_not_found`, the deleted patch or `deleting`
    /// removes those). One read at a time: a caller during a read waits for
    /// it.
    /// With `newerThan`, a read that started at or before that read number
    /// does not do (the opening after `ready` needs one that started after
    /// it): wait for it, then read again.
    private func refreshThreadList(newerThan floor: Int? = nil) async {
        while let running = listTask {
            let serial = listTaskSerial
            await running.value
            if floor.map({ serial > $0 }) ?? true { return }
        }
        listSerial += 1
        let serial = listSerial
        let task = Task {
            await self.readThreadList()
            if self.listTaskSerial == serial { self.listTask = nil }
        }
        listTask = task
        listTaskSerial = serial
        await task.value
    }

    private func readThreadList() async {
        listInFlight = true
        addedDuringList = []
        removedDuringList = []
        defer { listInFlight = false }
        let list: [(thread: NanodeThread, raw: Data)]
        do {
            list = try await api.threadsRaw(includeArchived: true)
        } catch let error as APIError {
            emit(.failure(context: "threads.refresh", error))
            return
        } catch {
            return
        }
        // A thread removed while the read was out (a deleted patch) stays
        // removed: the list is older than that.
        let fresh = list.filter { !removedDuringList.contains($0.thread.id) }
        let listed = Set(fresh.map(\.thread.id))
        for (thread, raw) in fresh { applyServerThread(thread, raw: raw) }
        for tid in Array(threads.keys) where !listed.contains(tid) && !addedDuringList.contains(tid) {
            removeThread(tid, emitList: false, keepOutbox: true)
        }
        emitThreads()
    }

    /// Re-read the thread list now.
    public func refreshThreads() async {
        await refreshThreadList()
    }

    private func removeThread(_ tid: UUIDString, emitList: Bool = true, keepOutbox: Bool = false) {
        if listInFlight { removedDuringList.insert(tid) }
        let known = threads.removeValue(forKey: tid) != nil
        let wasOpen = logs.removeValue(forKey: tid) != nil
        openOrder.removeAll { $0 == tid }
        pendingAppend[tid] = nil
        dirty[tid] = nil
        streamingFlush.removeValue(forKey: tid)?.cancel()
        resubscribeTimers.removeValue(forKey: tid)?.cancel()
        subscribeFailures[tid] = nil
        let rows = keepOutbox ? [] : outbox.filter { $0.threadID == tid }
        outbox.removeAll { !keepOutbox && $0.threadID == tid }
        for row in rows {
            inflight[row.clientMsgID] = nil
            ackTimers.removeValue(forKey: row.clientMsgID)?.cancel()
        }
        do {
            try store.deleteThread(tid, keepOutbox: keepOutbox)
        } catch {
            emit(.failure(context: "store.delete", .store(error)))
        }
        guard known || wasOpen || !rows.isEmpty else { return }
        emit(.threadRemoved(tid))
        if !rows.isEmpty { emitOutbox(tid) }
        if emitList { emitThreads() }
    }

    /// The thread list: the server's (archived included, `deleting` left
    /// out), and threads created here and not yet acknowledged, newest
    /// activity first.
    public func currentThreads() -> [NanodeThread] {
        var all = threads
        for row in outbox {
            guard case .createThread(let body) = row.kind, all[row.threadID] == nil else { continue }
            let title =
                body.title ?? body.message.map { String($0.text.prefix(80)) }.flatMap { $0.isEmpty ? nil : $0 }
                ?? "New thread"
            all[row.threadID] = NanodeThread(
                id: row.threadID, title: title, repo: body.repo, model: body.model ?? "", state: .pendingCreate,
                rev: 0, lastSeq: 0, lastReadSeq: 0, lastActivityAt: row.createdAt, createdAt: row.createdAt)
        }
        return all.values.sorted {
            ($0.lastActivityAt, $0.id.rawValue) > ($1.lastActivityAt, $1.id.rawValue)
        }
    }

    private func isPendingCreate(_ tid: UUIDString) -> Bool {
        outbox.contains { $0.threadID == tid && $0.isCreate }
    }

    // MARK: - Open threads

    /// Open a thread: load the stored thread and its newest stored events
    /// into a log, emit ``EngineUpdate/threadOpened(_:)`` at once, then
    /// subscribe when connected. A thread with nothing stored subscribes
    /// from the latest event and fetches its newest page by itself once
    /// caught up; older ones come with ``loadOlder(_:)``.
    public func open(_ tid: UUIDString) {
        if logs[tid] == nil {
            let stored = (try? store.thread(tid)) ?? nil
            let log: ThreadLog
            if isPendingCreate(tid) && stored?.lastApplied == nil {
                // Created here: its history starts at 1.
                log = ThreadLog(threadID: tid, afterSeq: 0)
            } else {
                let events = stored?.lastApplied == nil ? [] : ((try? store.events(tid, limit: options.openEventsLimit)) ?? [])
                let completed = (try? store.completedItemIDs(tid)) ?? []
                let seed = ThreadLogSeed(
                    lastApplied: stored?.lastApplied, lowSeq: stored?.lowSeq, thread: stored?.thread ?? threads[tid],
                    completedItemIDs: completed, events: events)
                log = ThreadLog(threadID: tid, seed: seed)
            }
            logs[tid] = log
            openOrder.append(tid)
            if !isPendingCreate(tid) { subscribe(tid) }
        }
        if let snapshot = snapshotOf(tid) { emit(.threadOpened(snapshot)) }
    }

    /// Close a thread: unsubscribe and drop it from memory.
    public func close(_ tid: UUIDString) {
        guard logs.removeValue(forKey: tid) != nil else { return }
        openOrder.removeAll { $0 == tid }
        if live { sendOp(.unsubscribe(ThreadRef(threadID: tid))) }
        flushAppend(tid)
        pendingAppend[tid] = nil
        dirty[tid] = nil
        streamingFlush.removeValue(forKey: tid)?.cancel()
        resubscribeTimers.removeValue(forKey: tid)?.cancel()
        subscribeFailures[tid] = nil
        autoOlder.remove(tid)
    }

    /// Older events of an open thread: from the store first, then from
    /// `GET …/events?before_seq=` (stored as they come). Emits
    /// ``EngineUpdate/eventsPrepended(threadID:events:hasOlder:)``, or
    /// ``EngineUpdate/olderEventsFailed(threadID:)`` when none came.
    public func loadOlder(_ tid: UUIDString) async {
        guard let log = logs[tid], !loadingOlder.contains(tid) else { return }
        guard let boundary = log.events.first?.seq ?? log.lastApplied.map({ $0 + 1 }), boundary > 1 else {
            emit(.eventsPrepended(threadID: tid, events: [], hasOlder: false))
            return
        }
        loadingOlder.insert(tid)
        defer { loadingOlder.remove(tid) }
        let stored = (try? store.events(tid, before: boundary, limit: options.olderPageSize)) ?? []
        if !stored.isEmpty, var current = logs[tid] {
            let result = current.prepend(stored)
            if !result.prepended.isEmpty {
                logs[tid] = current
                emit(.eventsPrepended(threadID: tid, events: result.prepended, hasOlder: Self.hasOlder(current)))
                // An older page can say what started a listed task and how it ended.
                if current.tasks != log.tasks { emitLive(tid, current) }
                return
            }
        }
        let page: EventsPage
        do {
            page = try await api.events(tid, .before(boundary, limit: options.olderPageSize))
        } catch {
            if let error = error as? APIError { emit(.failure(context: "events.older", error)) }
            emit(.olderEventsFailed(threadID: tid))
            return
        }
        guard var current = logs[tid] else { return }
        let tasksBefore = current.tasks
        let result = current.prepend(page.events)
        if !result.prepended.isEmpty {
            do {
                try store.prepend(threadID: tid, events: result.prepended, positionIfEmpty: current.lastApplied)
            } catch {
                emit(.failure(context: "store.prepend", .store(error)))
            }
        }
        logs[tid] = current
        emit(.eventsPrepended(threadID: tid, events: result.prepended, hasOlder: Self.hasOlder(current)))
        if current.tasks != tasksBefore { emitLive(tid, current) }
    }

    /// Whether events exist before the first one in memory.
    private static func hasOlder(_ log: ThreadLog) -> Bool {
        guard let first = log.events.first?.seq ?? log.lastApplied.map({ $0 + 1 }) else { return false }
        return first > 1
    }

    /// An open thread as the engine holds it now (`nil` when not open).
    public func snapshot(threadID tid: UUIDString) -> ThreadSnapshot? {
        flushAppend(tid)
        return snapshotOf(tid)
    }

    private func snapshotOf(_ tid: UUIDString) -> ThreadSnapshot? {
        guard let log = logs[tid] else { return nil }
        let thread = [log.thread, threads[tid]].compactMap { $0 }.max { $0.rev < $1.rev }
        let streaming = log.heldTexts
            .map { StreamingText(itemID: $0.key.itemID, kind: $0.key.kind, text: $0.value.text, base: $0.value.base) }
            .sorted { ($0.itemID, $0.kind.rawValue) < ($1.itemID, $1.kind.rawValue) }
        return ThreadSnapshot(
            threadID: tid, thread: thread, events: log.events, hasOlder: Self.hasOlder(log),
            outbox: outbox.filter { $0.threadID == tid }, streaming: streaming, terminals: log.terminals,
            desktop: log.desktop, tasks: log.tasks, phase: log.phase, lastApplied: log.lastApplied)
    }

    // MARK: - Sending

    /// Queue a message: the outbox row is written at once and its
    /// `client_msg_id` returned; the engine sends it (on the socket when
    /// live, else over HTTP) until it is acknowledged or refused for good.
    @discardableResult
    public func send(threadID tid: UUIDString, text: String, mode: MessageMode? = nil) -> String {
        let id = newLowercasedUUID()
        var row = OutboxRow(
            clientMsgID: id, threadID: tid, kind: .message(NewMessage(clientMsgID: id, text: text, mode: mode)),
            createdAt: Timestamp(clock.now()))
        if text.utf8.count > maxMessageTextBytes {
            row.state = .failed(code: .payloadTooLarge, message: "The message is over 128 KiB.")
        }
        add(row)
        return id
    }

    /// Queue a new thread (`POST /v1/threads` with this id, and the first
    /// message when given). It shows in the thread list at once. Returns
    /// the thread's id.
    @discardableResult
    public func createThread(
        id: UUIDString = .random(), repo: RepoRef? = nil, model: String? = nil, effort: String? = nil,
        title: String? = nil, message: String? = nil, mode: MessageMode? = nil
    ) -> UUIDString {
        let key = newLowercasedUUID()
        let body = CreateThreadRequest(
            id: id, title: title, repo: repo, model: model, effort: effort,
            message: message.map { NewMessage(clientMsgID: key, text: $0, mode: mode) })
        add(OutboxRow(clientMsgID: key, threadID: id, kind: .createThread(body), createdAt: Timestamp(clock.now())))
        emitThreads()
        return id
    }

    private func add(_ row: OutboxRow) {
        do {
            try store.insertOutbox(row)
        } catch {
            emit(.failure(context: "store.outbox", .store(error)))
        }
        outbox.append(row)
        emitOutbox(row.threadID)
        pumpOutbox()
    }

    /// Send a failed row again (same id).
    public func retryOutbox(clientMsgID: String) {
        guard let index = outbox.firstIndex(where: { $0.clientMsgID == clientMsgID }) else { return }
        outbox[index].state = .pending
        notBefore[clientMsgID] = nil
        failures[clientMsgID] = nil
        try? store.updateOutbox(outbox[index])
        emitOutbox(outbox[index].threadID)
        pumpOutbox()
    }

    /// Drop a row (a new thread's row takes its thread's messages with it).
    public func discardOutbox(clientMsgID: String) {
        guard let row = outbox.first(where: { $0.clientMsgID == clientMsgID }) else { return }
        removeRow(clientMsgID)
        if row.isCreate {
            for other in outbox where other.threadID == row.threadID { removeRow(other.clientMsgID) }
            if threads[row.threadID] == nil {
                logs[row.threadID] = nil
                openOrder.removeAll { $0 == row.threadID }
                emit(.threadRemoved(row.threadID))
            }
            emitThreads()
        }
        emitOutbox(row.threadID)
    }

    private func removeRow(_ id: String) {
        outbox.removeAll { $0.clientMsgID == id }
        inflight[id] = nil
        notBefore[id] = nil
        failures[id] = nil
        ackTimers.removeValue(forKey: id)?.cancel()
        do { try store.deleteOutbox(id) } catch { emit(.failure(context: "store.outbox", .store(error))) }
    }

    private func setRowState(_ id: String, _ state: OutboxRow.State) {
        guard let index = outbox.firstIndex(where: { $0.clientMsgID == id }), outbox[index].state != state else {
            return
        }
        outbox[index].state = state
        emitOutbox(outbox[index].threadID)
    }

    /// Whether the outbox may go over HTTP: the socket is not live and not
    /// about to be.
    private var httpAllowed: Bool {
        switch state {
        case .connecting, .connected: return false
        default: return true
        }
    }

    /// Send what can be sent, in the order written: a thread's creation
    /// before its messages; a thread's messages one at a time (the next goes
    /// when the one before is acknowledged).
    private func pumpOutbox() {
        guard started, ended == nil else { return }
        let now = clock.uptime()
        var blocked: Set<UUIDString> = []
        var nextWake: Duration?
        for row in outbox {
            let tid = row.threadID
            let id = row.clientMsgID
            if row.isFailed {
                if row.isCreate { blocked.insert(tid) }
                continue
            }
            if let at = notBefore[id], at > now {
                nextWake = nextWake.map { Swift.min($0, at) } ?? at
                blocked.insert(tid)
                continue
            }
            switch row.kind {
            case .createThread(let body):
                blocked.insert(tid)
                if inflight[id] == nil { startCreate(row, body) }
            case .message(let message):
                if blocked.contains(tid) { continue }
                // One unacknowledged message per thread, on the socket as over
                // HTTP: an error on one can then never put a later one first.
                if inflight[id] != nil {
                    blocked.insert(tid)
                    continue
                }
                if live, conn != nil {
                    sendOnSocket(row, message)
                    blocked.insert(tid)
                } else if httpAllowed {
                    startHTTPSend(row, message)
                    blocked.insert(tid)
                } else {
                    blocked.insert(tid)
                }
            }
        }
        if let nextWake { scheduleOutboxRetry(at: nextWake) }
    }

    private func scheduleOutboxRetry(at: Duration) {
        if let existing = outboxRetry, existing.at <= at { return }
        outboxRetry?.task.cancel()
        let clock = clock
        let wait = Swift.max(.zero, at - clock.uptime())
        outboxRetry = (
            at,
            Task {
                do { try await clock.sleep(for: wait) } catch { return }
                self.outboxRetry = nil
                self.pumpOutbox()
            }
        )
    }

    private func sendOnSocket(_ row: OutboxRow, _ message: NewMessage) {
        sendAttempt += 1
        let attempt = sendAttempt
        let id = row.clientMsgID
        inflight[id] = .socket(connection: connID, attempt: attempt)
        setRowState(id, .sending)
        sendOp(
            .send(SendMessage(threadID: row.threadID, clientMsgID: id, text: message.text, mode: message.mode)))
        let clock = clock
        let timeout = options.ackTimeout
        ackTimers.removeValue(forKey: id)?.cancel()
        ackTimers[id] = Task {
            do { try await clock.sleep(for: timeout) } catch { return }
            self.ackTimedOut(id, attempt: attempt)
        }
    }

    private func ackTimedOut(_ id: String, attempt: Int) {
        guard case .socket(_, attempt)? = inflight[id] else { return }
        inflight[id] = nil
        ackTimers[id] = nil
        setRowState(id, .pending)
        pumpOutbox()
    }

    private func startHTTPSend(_ row: OutboxRow, _ message: NewMessage) {
        let id = row.clientMsgID
        inflight[id] = .http
        setRowState(id, .sending)
        let api = api
        Task {
            do {
                _ = try await api.sendMessage(row.threadID, message)
                self.sent(id)
            } catch {
                self.sendFailed(id, error as? APIError ?? .network(error))
            }
        }
    }

    private func sent(_ id: String) {
        guard let row = outbox.first(where: { $0.clientMsgID == id }) else { return }
        removeRow(id)
        emitOutbox(row.threadID)
        pumpOutbox()
    }

    private func sendFailed(_ id: String, _ error: APIError) {
        inflight[id] = nil
        guard let row = outbox.first(where: { $0.clientMsgID == id }) else { return }
        outboxFailed(row, error)
    }

    /// A row was refused or got no answer: failed for good, or pending
    /// again after a delay.
    private func outboxFailed(_ row: OutboxRow, _ error: APIError, permanent: Bool? = nil) {
        let id = row.clientMsgID
        if permanent ?? error.isPermanent {
            guard let index = outbox.firstIndex(where: { $0.clientMsgID == id }) else { return }
            outbox[index].state = .failed(code: error.code, message: error.message)
            try? store.updateOutbox(outbox[index])
            emitOutbox(row.threadID)
            if error.code != .accountDeleting && error.code != .notAllowed {
                emit(.failure(context: "outbox.send", error))
            }
        } else {
            let n = failures[id, default: 0]
            failures[id] = n + 1
            let delay = error.retryAfter ?? (error.code == .rateLimited ? .seconds(1) : backoff(n))
            notBefore[id] = clock.uptime() + Swift.min(delay, .seconds(30))
            setRowState(id, .pending)
        }
        pumpOutbox()
    }

    private func startCreate(_ row: OutboxRow, _ body: CreateThreadRequest) {
        let id = row.clientMsgID
        inflight[id] = .create
        setRowState(id, .sending)
        let api = api
        Task {
            do {
                let (_, thread, raw) = try await api.createThreadRaw(body)
                self.created(id, thread, raw)
            } catch {
                self.createFailed(id, error as? APIError ?? .network(error))
            }
        }
    }

    private func created(_ id: String, _ thread: NanodeThread, _ raw: Data) {
        inflight[id] = nil
        guard let row = outbox.first(where: { $0.clientMsgID == id }) else { return }
        removeRow(id)
        applyServerThread(thread, raw: raw)
        emitThreads()
        emitOutbox(row.threadID)
        if logs[thread.id] != nil { subscribe(thread.id) }
        pumpOutbox()
    }

    private func createFailed(_ id: String, _ error: APIError) {
        inflight[id] = nil
        guard let index = outbox.firstIndex(where: { $0.clientMsgID == id }),
            case .createThread(var body) = outbox[index].kind
        else { return }
        guard error.code == .threadIDTaken else {
            outboxFailed(outbox[index], error)
            return
        }
        guard !renamed.contains(id) else {
            // Taken twice: that will not change.
            outboxFailed(outbox[index], error, permanent: true)
            return
        }
        // Someone else holds the id: choose another, once, in one
        // transaction for the creation and its messages.
        let old = body.id
        let new = UUIDString.random()
        body.id = new
        var moved = outbox
        for i in moved.indices where moved[i].threadID == old {
            moved[i].threadID = new
            if i == index { moved[i].kind = .createThread(body) }
        }
        do {
            try store.updateOutbox(moved.filter { $0.threadID == new })
        } catch {
            emit(.failure(context: "store.outbox", .store(error)))
            outboxFailed(outbox[index], APIError.store(error), permanent: false)
            return
        }
        renamed.insert(id)
        outbox = moved
        if logs.removeValue(forKey: old) != nil {
            logs[new] = ThreadLog(threadID: new, afterSeq: 0)
            openOrder = openOrder.map { $0 == old ? new : $0 }
        }
        emit(.threadRemoved(old))
        emitThreads()
        emitOutbox(new)
        pumpOutbox()
    }

    // MARK: - Other actions

    /// Abort the thread's open turn (`POST …/abort`).
    public func abort(_ tid: UUIDString) async throws {
        try await api.abort(tid)
    }

    /// Pause an idle thread's machine now (`POST …/pause`); `thread.patch`
    /// follows with `pausing`, then `warm`.
    public func pause(_ tid: UUIDString) async throws {
        try await api.pause(tid)
    }

    /// Start a paused or shut-down thread's machine without a message
    /// (`POST …/wake`); `thread.patch` follows with `waking`, then `active`.
    public func wake(_ tid: UUIDString) async throws {
        try await api.wake(tid)
    }

    /// Approve or deny an approval (`POST …/approvals/{id}`);
    /// `approval.resolved` follows in the log.
    public func decide(threadID tid: UUIDString, approvalID: UUIDString, decision: ApprovalDecision) async throws {
        try await api.decide(tid, approvalID: approvalID, decision: decision)
    }

    /// Mark the thread read up to `seq` (`PUT …/read`), coalesced: the
    /// highest `seq` asked wins and one request is out per thread.
    public func markRead(threadID tid: UUIDString, seq: Int64) {
        let done = Swift.max(
            threads[tid]?.lastReadSeq ?? 0, readSent[tid] ?? 0, readOut[tid] ?? 0, pendingRead[tid] ?? 0)
        if seq > done { pendingRead[tid] = seq }
        // A `seq` left from a failure goes with the next call too.
        guard pendingRead[tid] != nil, !readInFlight.contains(tid) else { return }
        readInFlight.insert(tid)
        Task { await self.flushReads(tid) }
    }

    /// One request out per thread; a `seq` counts as sent only once the
    /// server took it. A failure puts it back and tries again (three times,
    /// with backoff), then waits for the next ``markRead(threadID:seq:)``.
    private func flushReads(_ tid: UUIDString) async {
        var failed = 0
        while let seq = pendingRead.removeValue(forKey: tid) {
            readOut[tid] = seq
            do {
                try await api.markRead(tid, seq: seq)
                readOut[tid] = nil
                readSent[tid] = Swift.max(readSent[tid] ?? 0, seq)
                failed = 0
            } catch {
                readOut[tid] = nil
                let apiError = error as? APIError ?? .network(error)
                emit(.failure(context: "threads.read", apiError))
                if apiError.isPermanent { continue }
                pendingRead[tid] = Swift.max(pendingRead[tid] ?? 0, seq)
                failed += 1
                guard failed < 3 else { break }
                do { try await clock.sleep(for: backoff(failed - 1)) } catch { break }
            }
        }
        readInFlight.remove(tid)
    }

    /// Archive (or unarchive) a thread.
    public func archive(_ tid: UUIDString, archived: Bool = true) async throws {
        let thread = try await api.patchThread(tid, PatchThreadRequest(archived: archived))
        if applyServerThread(thread, raw: nil) { emitThreads() }
    }

    /// Change what the thread runs on from its next turn. No `effort` runs
    /// the model at its default. Returns the server's answer.
    @discardableResult
    public func changeModel(_ tid: UUIDString, model: String, effort: String?) async throws -> NanodeThread {
        let thread = try await api.patchThread(tid, PatchThreadRequest(model: model, effort: effort))
        if applyServerThread(thread, raw: nil) { emitThreads() }
        return thread
    }

    /// Delete a thread (`DELETE`); it leaves the list and the store at once.
    public func delete(_ tid: UUIDString) async throws {
        try await api.deleteThread(tid)
        removeThread(tid)
    }

    // MARK: - Background tasks

    // The routes need an `active` thread and never wake one: asleep they
    // answer 409 `thread_not_active`, an unknown task 404 `not_found`, a
    // machine that does not answer 503 `unavailable`. Each throws that
    // ``APIError``. Task output is never stored.

    /// Read an open thread's tasks again (`GET …/tasks`), for what only the
    /// machine knows: `output_bytes`, and tasks whose events were missed.
    /// What the events said is kept; ``EngineUpdate/live(threadID:terminals:desktop:tasks:)``
    /// follows. Returns the list as the engine now holds it.
    @discardableResult
    public func refreshTasks(_ tid: UUIDString) async throws -> [BackgroundTask] {
        let askedAfter = logs[tid]?.lastApplied
        let list = try await api.tasks(tid)
        guard var log = logs[tid] else { return list.tasks.map { BackgroundTask(info: $0) } }
        log.replaceTasks(list.tasks, askedAfter: askedAfter)
        logs[tid] = log
        emitLive(tid, log)
        return log.tasks
    }

    /// A slice of a task's output (`GET …/tasks/{task_id}/output`). Without
    /// `offset`, the last `limit` bytes (``taskOutputDefaultBytes`` when nil):
    /// the first read. To follow a running task, read again from the
    /// answer's `nextOffset`; to read further back, from an earlier offset.
    public func taskOutput(
        threadID tid: UUIDString, taskID: String, offset: Int64? = nil, limit: Int64? = nil
    ) async throws -> TaskOutput {
        try await api.taskOutput(tid, taskID: taskID, offset: offset, limit: limit)
    }

    /// Stop a running task (`POST …/tasks/{task_id}/stop`); safe to repeat.
    /// The answer goes into the thread's list at once; the `task.ended` that
    /// follows adds who stopped it. Returns the task as the engine now holds it.
    @discardableResult
    public func stopTask(threadID tid: UUIDString, taskID: String) async throws -> BackgroundTask {
        let stopped = try await api.stopTask(tid, taskID: taskID)
        guard var log = logs[tid] else { return BackgroundTask(info: stopped.task) }
        log.updateTask(stopped.task)
        logs[tid] = log
        emitLive(tid, log)
        return log.task(id: taskID) ?? BackgroundTask(info: stopped.task)
    }

    // MARK: - Verify

    /// Compare the stored events of a thread with every page of
    /// `GET …/events` and report the first difference (debug; the exit
    /// test uses it).
    public func verify(_ tid: UUIDString) async throws -> VerifyReport {
        var server: [Event] = []
        var after: Int64 = 0
        var lastSeq: Int64 = 0
        while true {
            let page = try await api.events(tid, .after(after, limit: options.resyncPageSize))
            lastSeq = page.lastSeq
            server += page.events
            guard let last = page.events.last, last.seq < page.lastSeq else { break }
            after = last.seq
        }
        let stored: [Event]
        let position: StoredThread?
        do {
            stored = try store.allEvents(tid)
            position = try store.thread(tid)
        } catch {
            throw APIError.store(error)
        }
        var report = VerifyReport(
            threadID: tid, serverLastSeq: lastSeq, serverCount: server.count,
            storedRange: position.flatMap { p in p.lowSeq.flatMap { low in p.lastApplied.map { low...$0 } } },
            storedCount: stored.count, firstDifference: nil)
        var bySeq: [Int64: Event] = [:]
        for event in server {
            if bySeq[event.seq] != nil {
                report.firstDifference = .twice(seq: event.seq)
                return report
            }
            bySeq[event.seq] = event
        }
        let storedBySeq = Dictionary(stored.map { ($0.seq, $0) }, uniquingKeysWith: { a, _ in a })
        let top = Swift.max(lastSeq, stored.last?.seq ?? 0, server.last?.seq ?? 0)
        guard top > 0 else { return report }
        for seq in 1...top {
            switch (storedBySeq[seq], bySeq[seq]) {
            case (nil, nil):
                continue
            case (nil, .some):
                report.firstDifference = .missing(seq: seq)
            case (.some, nil):
                report.firstDifference = .extra(seq: seq)
            case (.some(let mine), .some(let theirs)):
                if mine.type != theirs.type {
                    report.firstDifference = .typeDiffers(seq: seq, stored: mine.type, server: theirs.type)
                } else if mine.turnID != theirs.turnID {
                    report.firstDifference = .turnIDDiffers(seq: seq)
                } else if mine.data != theirs.data {
                    report.firstDifference = .dataDiffers(seq: seq)
                } else if mine.threadID != theirs.threadID {
                    report.firstDifference = .threadIDDiffers(seq: seq)
                }
            }
            if report.firstDifference != nil { return report }
        }
        return report
    }

    // MARK: - Emitting

    private func emit(_ update: EngineUpdate) {
        hub.yield(update)
    }

    private func emitThreads() {
        emit(.threads(currentThreads()))
    }

    private func emitOutbox(_ tid: UUIDString) {
        emit(.outbox(threadID: tid, rows: outbox.filter { $0.threadID == tid }))
    }

    private func setState(_ new: ConnectionState) {
        guard state != new else { return }
        state = new
        emit(.connection(new))
    }
}
