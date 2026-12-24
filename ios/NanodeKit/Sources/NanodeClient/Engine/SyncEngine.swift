import Foundation
import NanodeProto
import NanodeSync

/// The engine: the port of client.rs's `Connection`, plus what a phone
/// needs (the store, the outbox, the thread list, presence).
///
/// One actor owns the socket. Everything the interface needs comes out of
/// ``updates``; it never talks to the network itself. Here are its state, its
/// lifecycle and what it emits; what it does is in the extensions beside this
/// file, which is why the state is not `private`.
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

    // Threads.
    var threads: [UUIDString: NanodeThread] = [:]
    var openThreads: [UUIDString: OpenThread] = [:]
    /// Threads opened so far: gives each its ordinal.
    var openedCount = 0

    // The thread list's read.
    var listInFlight = false
    var addedDuringList: Set<UUIDString> = []
    var removedDuringList: Set<UUIDString> = []
    var listTask: Task<Void, Never>?
    /// Reads started so far, and the number of the one out.
    var listSerial = 0
    var listTaskSerial = 0

    // Messages and new threads on their way out.
    var outbox = Outbox()
    /// Sends on a socket so far: tells one of a row from the next.
    var sendAttempt = 0
    var outboxRetry: (at: Duration, task: Task<Void, Never>)?

    /// How far threads are read; kept when one is closed.
    var reads: [UUIDString: ReadMark] = [:]

    // Lifecycle.
    var started = false
    var foreground = true
    var visibleThread: UUIDString?
    var replacedHold = false
    var refused = false
    /// A 4403 was answered by a working `GET /v1/me`: reconnect once.
    var forbiddenRetried = false
    var ended: SessionEndReason?
    var state: ConnectionState = .idle
    var loopTask: Task<Void, Never>?
    var loopGeneration = 0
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
    var live = false
    var lastHeard: Duration = .zero
    var connectionTimers: [Task<Void, Never>] = []
    var refreshTimer: Task<Void, Never>?
    var pingCounter: Int64 = 0

    /// Text frames that did not decode (dropped, never fatal).
    public internal(set) var droppedFrames = 0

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
            outbox.load(rows)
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
        for tid in Set(outbox.rows.map(\.threadID)) { emitOutbox(tid) }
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
        for open in openThreads.values { open.cancelTimers() }
        for tid in reads.keys { reads[tid]?.cancelTimer() }
        outboxRetry?.task.cancel()
        outboxRetry = nil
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
            for tid in reads.keys { leaveRead(tid) }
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

    func endSession(_ reason: SessionEndReason) {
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

    // MARK: - Emitting

    func emit(_ update: EngineUpdate) {
        hub.yield(update)
    }

    func emitThreads() {
        emit(.threads(currentThreads()))
    }

    func emitOutbox(_ tid: UUIDString) {
        emit(.outbox(threadID: tid, rows: outbox.rows(of: tid)))
    }

    func setState(_ new: ConnectionState) {
        guard state != new else { return }
        state = new
        emit(.connection(new))
    }
}
