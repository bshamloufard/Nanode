import Foundation
import NanodeProto
import NanodeSync

// Sending messages and new threads, until each is acknowledged or refused.

extension SyncEngine {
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

    /// Send a failed row again (same id).
    public func retryOutbox(clientMsgID: String) {
        guard let row = outbox.row(clientMsgID) else { return }
        outbox.forgetFailures(clientMsgID)
        if let changed = outbox.setState(clientMsgID, .pending) { try? store.updateOutbox(changed) }
        emitOutbox(row.threadID)
        pumpOutbox()
    }

    /// Drop a row (a new thread's row takes its thread's messages with it).
    public func discardOutbox(clientMsgID: String) {
        guard let row = outbox.row(clientMsgID) else { return }
        removeRow(clientMsgID)
        if row.isCreate {
            for other in outbox.rows(of: row.threadID) { removeRow(other.clientMsgID) }
            if threads[row.threadID] == nil {
                letGo(row.threadID)
                emit(.threadRemoved(row.threadID))
            }
            emitThreads()
        }
        emitOutbox(row.threadID)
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

    private func removeRow(_ id: String) {
        outbox.remove(id)
        do { try store.deleteOutbox(id) } catch { emit(.failure(context: "store.outbox", .store(error))) }
    }

    /// `pending` and `sending` are not written: a row read back from the
    /// store has not been acknowledged either way.
    func setRowState(_ id: String, _ state: OutboxRow.State) {
        if let row = outbox.setState(id, state) { emitOutbox(row.threadID) }
    }

    /// Whether the outbox may go over HTTP: the socket is not live and not
    /// about to be.
    private var httpAllowed: Bool {
        switch state {
        case .connecting, .connected: return false
        default: return true
        }
    }

    /// Send what ``Outbox/due(at:canSendMessages:)`` says may go.
    func pumpOutbox() {
        guard started, ended == nil else { return }
        let onSocket = live && conn != nil
        let (due, wake) = outbox.due(at: clock.uptime(), canSendMessages: onSocket || httpAllowed)
        for row in due {
            switch row.kind {
            case .createThread(let body): startCreate(row, body)
            case .message(let message) where onSocket: sendOnSocket(row, message)
            case .message(let message): startHTTPSend(row, message)
            }
        }
        if let wake { scheduleOutboxRetry(at: wake) }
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
        outbox.wentOut(id, by: .socket(attempt: attempt))
        setRowState(id, .sending)
        sendOp(
            .send(SendMessage(threadID: row.threadID, clientMsgID: id, text: message.text, mode: message.mode)))
        let clock = clock
        let timeout = options.ackTimeout
        let timer = Task {
            do { try await clock.sleep(for: timeout) } catch { return }
            self.ackTimedOut(id, attempt: attempt)
        }
        outbox.awaitAck(id, timer)
    }

    private func ackTimedOut(_ id: String, attempt: Int) {
        guard outbox.route(of: id) == .socket(attempt: attempt) else { return }
        outbox.cameBack(id)
        setRowState(id, .pending)
        pumpOutbox()
    }

    func onAck(_ ack: Ack) {
        guard let row = outbox.row(ack.clientMsgID) else { return }
        removeRow(row.clientMsgID)
        emitOutbox(row.threadID)
        // The thread's next message may go now.
        pumpOutbox()
    }

    private func startHTTPSend(_ row: OutboxRow, _ message: NewMessage) {
        let id = row.clientMsgID
        outbox.wentOut(id, by: .http)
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
        guard let row = outbox.row(id) else { return }
        removeRow(id)
        emitOutbox(row.threadID)
        pumpOutbox()
    }

    private func sendFailed(_ id: String, _ error: APIError) {
        outbox.cameBack(id)
        guard let row = outbox.row(id) else { return }
        outboxFailed(row, error)
    }

    /// A row was refused or got no answer: failed for good, or pending
    /// again after a delay.
    func outboxFailed(_ row: OutboxRow, _ error: APIError, permanent: Bool? = nil) {
        let id = row.clientMsgID
        if permanent ?? error.isPermanent {
            let failed = OutboxRow.State.failed(code: error.code, message: error.message)
            if let changed = outbox.setState(id, failed) { try? store.updateOutbox(changed) }
            emitOutbox(row.threadID)
            if error.code != .accountDeleting && error.code != .notAllowed {
                emit(.failure(context: "outbox.send", error))
            }
        } else {
            let earlier = outbox.countFailure(id)
            let delay = error.retryAfter ?? (error.code == .rateLimited ? .seconds(1) : backoff(earlier))
            outbox.hold(id, until: clock.uptime() + Swift.min(delay, .seconds(30)))
            setRowState(id, .pending)
        }
        pumpOutbox()
    }

    private func startCreate(_ row: OutboxRow, _ body: CreateThreadRequest) {
        let id = row.clientMsgID
        outbox.wentOut(id, by: .create)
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
        outbox.cameBack(id)
        guard let row = outbox.row(id) else { return }
        removeRow(id)
        applyServerThread(thread, raw: raw)
        emitThreads()
        emitOutbox(row.threadID)
        if let open = openThreads[thread.id] { subscribe(open) }
        pumpOutbox()
    }

    private func createFailed(_ id: String, _ error: APIError) {
        outbox.cameBack(id)
        guard let row = outbox.row(id), case .createThread(var body) = row.kind else { return }
        guard error.code == .threadIDTaken else {
            outboxFailed(row, error)
            return
        }
        guard !outbox.hasNewThreadID(id) else {
            // Taken twice: that will not change.
            outboxFailed(row, error, permanent: true)
            return
        }
        // Someone else holds the id: choose another, once, in one
        // transaction for the creation and its messages.
        let old = body.id
        let new = UUIDString.random()
        body.id = new
        var moved = outbox.rows(of: old)
        for i in moved.indices {
            moved[i].threadID = new
            if moved[i].clientMsgID == id { moved[i].kind = .createThread(body) }
        }
        do {
            try store.updateOutbox(moved)
        } catch {
            emit(.failure(context: "store.outbox", .store(error)))
            outboxFailed(row, APIError.store(error), permanent: false)
            return
        }
        outbox.choseNewThreadID(id)
        outbox.replace(moved)
        if let open = letGo(old) {
            openThreads[new] = OpenThread(log: ThreadLog(threadID: new, afterSeq: 0), ordinal: open.ordinal)
        }
        emit(.threadRemoved(old))
        emitThreads()
        emitOutbox(new)
        pumpOutbox()
    }
}
