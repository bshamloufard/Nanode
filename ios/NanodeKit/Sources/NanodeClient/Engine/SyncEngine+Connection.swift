import Foundation
import NanodeProto
import NanodeSync

// The socket: opening it, keeping it, losing it, and handing what comes on it
// to the thread, the outbox or the terminal it is for.

extension SyncEngine {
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

    func backoff(_ n: Int) -> Duration {
        Self.backoff(n, start: options.backoffStart, max: options.backoffMax)
    }

    func connectionLoop(_ generation: Int) async {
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

    func teardownConnection() {
        terminalsLost()
        conn = nil
        readySeen = false
        live = false
        for t in connectionTimers { t.cancel() }
        connectionTimers.removeAll()
        refreshTimer?.cancel()
        refreshTimer = nil
        for open in openThreads.values {
            open.resubscribeTimer?.cancel()
            open.resubscribeTimer = nil
            applyReplayed(open)
            open.log.disconnected()
        }
        // A send with no ack goes again after the next `ready`.
        for id in outbox.socketLost() { setRowState(id, .pending) }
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
    func connectionLost(_ id: Int) {
        guard id == connID else { return }
        connID += 1
        // Nothing more goes out on it; the loop tears down the rest too.
        teardownConnection()
    }

    func scheduleRefreshTimer() {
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
        for open in openThreads.values.sorted(by: { $0.ordinal < $1.ordinal })
        where !open.isResyncing && !outbox.isCreating(open.id) {
            subscribe(open)
        }
        scheduleRefreshTimer()
        pumpOutbox()
        // What was not taken before, or not sent.
        for tid in reads.keys { sendRead(tid) }
    }

    func sendOp(_ message: ClientMessage) {
        guard readySeen, let conn, let text = try? message.jsonString() else { return }
        conn.send(text: text)
    }

    private func handle(_ message: ServerMessage, raw: String, connection id: Int) async {
        switch message {
        case .ready:
            break
        case .baseline(let baseline):
            guard let open = openThreads[baseline.threadID] else { return }
            open.log.onBaseline(baseline)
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
    static func rawThread(_ raw: String) -> Data? {
        guard let value = try? JSONValue(data: Data(raw.utf8)), let thread = value.objectValue?["thread"] else {
            return nil
        }
        return try? thread.jsonData()
    }

    private func onServerError(_ error: ServerError) {
        let apiError = APIError(status: error.code.httpStatus ?? 0, code: error.code, message: error.message)
        guard let ref = error.ref else {
            emit(.failure(context: "socket", apiError))
            return
        }
        if terminalOpenFailed(reqID: ref, apiError) { return }
        if let row = outbox.row(ref) {
            outbox.cameBack(ref)
            outboxFailed(row, apiError)
            return
        }
        if let tid = UUIDString(ref), let open = openThreads[tid] {
            if error.code == .threadNotFound || error.code == .threadDeleting {
                removeThread(tid)
            } else if !apiError.isPermanent {
                // `rate_limited`, `unavailable`, `internal`, an unknown code:
                // the subscription is not open; ask again after a wait.
                resubscribe(open, atLeast: .seconds(1))
            } else {
                emit(.failure(context: "subscribe", apiError))
            }
            return
        }
        emit(.failure(context: "socket", apiError))
    }
}
