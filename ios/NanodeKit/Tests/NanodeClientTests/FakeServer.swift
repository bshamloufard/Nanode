import Foundation
import NanodeProto
import Synchronization

@testable import NanodeClient

/// An in-process control plane and Supabase Auth for the engine's tests:
/// HTTP routes through ``http``, sockets through ``transport``. It keeps
/// threads and their events, replays on `subscribe` as the contract says,
/// and records a trace of what the client did, in order.
final class FakeServer: Sendable {
    enum RefreshMode: Sendable {
        case ok
        case refuse(Int)
        case network
        /// Wait for ``releaseRefresh()``.
        case gated
    }

    struct State {
        var threads: [UUIDString: NanodeThread] = [:]
        var events: [UUIDString: [Event]] = [:]
        var openItems: [UUIDString: [OpenItem]] = [:]
        var accessTokens: Set<String> = []
        var refreshTokens: Set<String> = []
        var tokenCounter = 0
        var refreshCount = 0
        var refreshMode = RefreshMode.ok
        var closeOnConnect: [Int] = []
        var dropAfterReplayEvents: Int?
        var ackSends = true
        var resyncThreshold: Int64 = 2000
        var meError: (Int, String)?
        var force401Once: Set<String> = []
        var subscribed: [Int: Set<UUIDString>] = [:]
        var trace: [String] = []
        var clientMsgIDs: [String: Int64] = [:]
        var takenIDs: Set<UUIDString> = []
        var sendFailure: (Int, String)?
        var socketsRefused = false
        var answerPings = true
        var eventsFailure: Int?
        var listFailure: Int?
        var holdLists = false
        var subscribeErrors: [UUIDString: String] = [:]
        var gapOnReplay: Set<UUIDString> = []
        var failSendOnce: Set<String> = []
        var messagesHTTPDown = false
        var always401Suffixes: [String] = []
        var meNetworkFailures = 0
        var readFailures = 0
        var takeAll = false
        /// `POST /v1/threads` answers this.
        var createFailure: (Int, String)?
        var closeAfterReady: [Int] = []
        var subscribeErrorOnce: [UUIDString: String] = [:]
        /// `term.open`: answer this error code instead.
        var termOpenError: String?
        /// `term.open`: answer nothing.
        var termOpenSilent = false
        /// Output sent right after each `term.attached` (the scrollback).
        var termScrollback: [String] = []
        var termChannels: [Int: UInt16] = [:]
        var termUserCount = 0
        var termOpens: [TermOpen] = []
        var keychainCheck: (@Sendable (String) -> Bool)?
        var tokenUseViolations = 0
        /// Each thread's background tasks, as the machine reports them.
        var tasks: [UUIDString: [TaskInfo]] = [:]
        /// Each task's output, by task id.
        var taskOutputs: [String: String] = [:]
        /// The task routes answer 503 (the machine does not answer).
        var tasksUnavailable = false
        /// `GET …/tasks` reads the list when it arrives and answers when released.
        var holdTaskLists = false
    }

    let state = Mutex(State())
    let clock: any EngineClock
    let userID = UUIDString.random()
    let refreshGate = AsyncQueue<Int>()
    let listGate = AsyncQueue<Int>()
    let taskListGate = AsyncQueue<Int>()

    /// Let every held `GET /v1/threads` answer.
    func releaseLists() {
        while listGate.waiting > 0 { listGate.push(0) }
    }

    /// `client_msg_id`s in the order the server accepted them.
    var acceptedOrder: [String] {
        state.withLock { s in s.clientMsgIDs.sorted { $0.value < $1.value }.map(\.key) }
    }
    let config = ServerConfig(
        nanodeURL: URL(string: "http://nanode.test")!, supabaseURL: URL(string: "http://supabase.test")!,
        publishableKey: "pk-test")

    private let transportBox = Mutex<FakeSocketTransport?>(nil)

    init(clock: any EngineClock) {
        self.clock = clock
    }

    var transport: FakeSocketTransport {
        transportBox.withLock { box in
            if let t = box { return t }
            let t = FakeSocketTransport(
                onConnect: { [weak self] c in try self?.onConnect(c) },
                onSend: { [weak self] c, text in self?.onSend(c, text) })
            box = t
            return t
        }
    }

    private let httpBox = Mutex<StubHTTP?>(nil)

    var httpTransport: StubHTTP {
        httpBox.withLock { box in
            if let h = box { return h }
            let h = StubHTTP { [weak self] request in
                guard let self else { throw URLError(.cancelled) }
                return try await self.http(request)
            }
            box = h
            return h
        }
    }

    var trace: [String] { state.withLock { $0.trace } }
    var refreshCount: Int { state.withLock { $0.refreshCount } }

    func update(_ body: (inout State) -> Void) { state.withLock { body(&$0) } }

    private func log(_ entry: String) { state.withLock { $0.trace.append(entry) } }

    // MARK: - Threads and events

    @discardableResult
    func addThread(title: String = "t", events count: Int = 0) -> UUIDString {
        let id = UUIDString.random()
        let now = Timestamp(clock.now())
        state.withLock {
            $0.threads[id] = NanodeThread(
                id: id, title: title, model: "m", state: .active, rev: 1, lastSeq: 0, lastReadSeq: 0,
                lastActivityAt: now, createdAt: now)
            $0.events[id] = []
        }
        append(id, "thread.created", ["title": .string(title), "model": "m"])
        for i in 1..<max(1, count) {
            append(id, "notice", ["level": "info", "code": "extension_notify", "message": .string("n\(i)")])
        }
        return id
    }

    func thread(_ id: UUIDString) -> NanodeThread? { state.withLock { $0.threads[id] } }
    func events(_ id: UUIDString) -> [Event] { state.withLock { $0.events[id] ?? [] } }

    /// Append an event (pushed to live subscribers, with a `thread.patch`
    /// to every socket).
    @discardableResult
    func append(_ tid: UUIDString, _ type: String, _ data: JSONValue, turnID: UUIDString? = nil) -> Event {
        let (event, thread) = state.withLock { s -> (Event, NanodeThread) in
            let seq = Int64((s.events[tid] ?? []).count + 1)
            let event = Event(
                threadID: tid, seq: seq, ts: Timestamp(clock.now()), type: type, turnID: turnID, data: data)
            s.events[tid, default: []].append(event)
            var t = s.threads[tid]!
            t.rev += 1
            t.lastSeq = seq
            t.lastActivityAt = event.ts
            s.threads[tid] = t
            if type == "item.completed", let id = data.objectValue?["item"]?.objectValue?["id"]?.stringValue {
                s.openItems[tid]?.removeAll { $0.itemID == id }
            }
            return (event, t)
        }
        pushLive(tid, .event(event))
        pushAll(.threadPatch(.full(thread)))
        return event
    }

    /// The positions of every `PUT …/read` that came, in order.
    var reads: [Int64] {
        httpTransport.requests.filter { $0.url?.path.hasSuffix("/read") == true }
            .compactMap { $0.httpBody.flatMap { try? NanodeJSON.decode(MarkReadRequest.self, from: $0) }?.seq }
    }

    func itemStarted(_ tid: UUIDString, _ itemID: String) {
        state.withLock { $0.openItems[tid, default: []].append(OpenItem(itemID: itemID, kind: .text, text: "")) }
        append(
            tid, "item.started",
            ["item": ["id": .string(itemID), "kind": "agent_message", "title": "Message", "text": ""]])
    }

    func itemCompleted(_ tid: UUIDString, _ itemID: String, text: String) {
        append(
            tid, "item.completed",
            ["item": ["id": .string(itemID), "kind": "agent_message", "title": "Message", "text": .string(text)]])
    }

    /// Stream text into an open item (held for the next `caught_up`).
    func delta(_ tid: UUIDString, _ itemID: String, offset: Int64, _ text: String) {
        state.withLock { s in
            if let i = s.openItems[tid]?.firstIndex(where: { $0.itemID == itemID }) {
                var item = s.openItems[tid]![i]
                let keep = WireText.prefix(item.text, scalars: Int(offset))
                item.text = keep + text
                s.openItems[tid]![i] = item
            }
        }
        pushLive(tid, .delta(Delta(threadID: tid, itemID: itemID, kind: .text, offset: offset, text: text)))
    }

    func pushLive(_ tid: UUIDString, _ message: ServerMessage) {
        let live = state.withLock { $0.subscribed }
        for c in transport.connections where !c.isClosed && live[c.id, default: []].contains(tid) {
            c.push(message)
        }
    }

    func pushAll(_ message: ServerMessage) {
        for c in transport.connections where !c.isClosed { c.push(message) }
    }

    /// The socket in use, if any.
    var current: FakeConnection? { transport.connections.last { !$0.isClosed } }

    /// Every connection's sent ops, in order.
    func sent(_ op: String) -> [ClientMessage] {
        transport.connections.flatMap(\.sentMessages).filter { $0.op == op }
    }

    func subscribes(_ tid: UUIDString) -> [Int64?] {
        sent("subscribe").compactMap { m -> Int64?? in
            if case .subscribe(let s) = m, s.threadID == tid { return .some(s.afterSeq) }
            return nil
        }
    }

    /// Cut every socket without a close frame.
    func dropSockets() {
        for c in transport.connections where !c.isClosed { c.serverClose(SocketClosed.abnormal) }
    }

    // MARK: - Socket

    private func token(_ headers: [String: String]) -> String {
        String((headers["Authorization"] ?? "").dropFirst("Bearer ".count))
    }

    private func onConnect(_ c: FakeConnection) throws {
        log("ws connect")
        let (code, valid) = state.withLock { s -> (Int?, Bool) in
            (s.closeOnConnect.isEmpty ? nil : s.closeOnConnect.removeFirst(), s.accessTokens.contains(token(c.headers)))
        }
        if state.withLock({ $0.socketsRefused }) { throw URLError(.cannotConnectToHost) }
        if let code {
            c.serverClose(code)
            return
        }
        guard valid else {
            c.serverClose(CloseCode.unauthorized)
            return
        }
        c.push(
            .ready(
                Ready(
                    userID: userID, deviceID: "00000000-0000-0000-0000-0000000000d1", serverTime: Timestamp(clock.now())
                )))
        if let after = state.withLock({ $0.closeAfterReady.isEmpty ? nil : $0.closeAfterReady.removeFirst() }) {
            c.serverClose(after)
        }
    }

    private func onSend(_ c: FakeConnection, _ text: String) {
        guard let message = try? NanodeJSON.decode(ClientMessage.self, from: Data(text.utf8)) else { return }
        switch message {
        case .presence(let p):
            log("ws> presence \(p.state)")
        case .subscribe(let s):
            log("ws> subscribe \(s.afterSeq.map(String.init) ?? "latest")")
            subscribe(c, s)
        case .unsubscribe(let u):
            log("ws> unsubscribe")
            state.withLock { _ = $0.subscribed[c.id]?.remove(u.threadID) }
        case .send(let m):
            log("ws> send \(m.clientMsgID)")
            let (ack, failure) = state.withLock { s -> (Bool, (Int, String)?) in
                if s.failSendOnce.remove(m.clientMsgID) != nil { return (s.ackSends, (503, "unavailable")) }
                return (s.ackSends, s.sendFailure)
            }
            if let failure {
                c.push(.error(ServerError(code: ErrorCode(rawValue: failure.1), message: "no", ref: m.clientMsgID)))
                return
            }
            // Accepted either way; with `ackSends` false the ack is lost.
            let seq = accept(m.threadID, NewMessage(clientMsgID: m.clientMsgID, text: m.text, mode: m.mode))
            guard ack else { return }
            c.push(.ack(Ack(clientMsgID: m.clientMsgID, threadID: m.threadID, seq: seq)))
        case .ping(let p):
            log("ws> ping")
            if state.withLock({ $0.answerPings }) { c.push(.pong(p)) }
        case .auth(let a):
            log("ws> auth")
            if state.withLock({ $0.accessTokens.contains(a.token.value) }) {
                c.push(.authOK(AuthOK(userID: userID, expiresAt: Timestamp(clock.now().addingTimeInterval(3600)))))
            } else {
                c.serverClose(CloseCode.unauthorized)
            }
        case .termOpen(let o):
            log("ws> term.open \(o.terminalID ?? "new")")
            let (error, silent, scrollback, channel, terminal) = state.withLock {
                s -> (String?, Bool, [String], UInt16, String) in
                s.termOpens.append(o)
                let ch = s.termChannels[c.id, default: 0] + 1
                s.termChannels[c.id] = ch
                var terminal = o.terminalID ?? ""
                if o.terminalID == nil {
                    s.termUserCount += 1
                    terminal = "u\(s.termUserCount)"
                }
                return (s.termOpenError, s.termOpenSilent, s.termScrollback, ch, terminal)
            }
            if let error {
                c.push(.error(ServerError(code: ErrorCode(rawValue: error), message: "no", ref: o.reqID)))
                return
            }
            if silent { return }
            c.push(
                .termAttached(
                    TermAttached(
                        reqID: o.reqID, threadID: o.threadID, terminalID: terminal, channel: channel, cols: o.cols,
                        rows: o.rows)))
            for text in scrollback { c.pushOutput(channel, text) }
        case .termDetach(let d):
            log("ws> term.detach \(d.channel)")
            c.push(.termClosed(TermClosed(channel: d.channel)))
        case .termResize(let r):
            log("ws> term.resize \(r.channel) \(r.cols)x\(r.rows)")
        default:
            log("ws> \(message.op)")
        }
    }

    private func subscribe(_ c: FakeConnection, _ s: Subscribe) {
        let tid = s.threadID
        let snapshot = state.withLock { st -> (NanodeThread, [Event], Int64, Int?, [OpenItem])? in
            st.subscribed[c.id, default: []].remove(tid)
            guard let thread = st.threads[tid] else { return nil }
            return (thread, st.events[tid] ?? [], st.resyncThreshold, st.dropAfterReplayEvents, st.openItems[tid] ?? [])
        }
        if let code = state.withLock({ $0.subscribeErrorOnce.removeValue(forKey: tid) ?? $0.subscribeErrors[tid] }) {
            c.push(.error(ServerError(code: ErrorCode(rawValue: code), message: "no", ref: tid.rawValue)))
            return
        }
        guard let (thread, events, threshold, dropAfter, open) = snapshot else {
            c.push(.error(ServerError(code: .threadNotFound, message: "No such thread.", ref: tid.rawValue)))
            return
        }
        let last = events.last?.seq ?? 0
        if let after = s.afterSeq, last - after > threshold {
            c.push(.resync(Resync(threadID: tid, lastSeq: last)))
            return
        }
        c.push(.baseline(Baseline(threadID: tid, thread: thread)))
        if state.withLock({ $0.gapOnReplay.contains(tid) }) {
            // A broken server: an event past the next one, then caught_up.
            c.push(.event(Event(threadID: tid, seq: last + 2, ts: Timestamp(clock.now()), type: "notice")))
            c.push(.caughtUp(CaughtUp(threadID: tid, seq: last)))
            return
        }
        let replay = s.afterSeq.map { a in events.filter { $0.seq > a } } ?? []
        for (i, event) in replay.enumerated() {
            if let dropAfter, i == dropAfter {
                state.withLock { $0.dropAfterReplayEvents = nil }
                c.serverClose(SocketClosed.abnormal)
                return
            }
            c.push(.event(event))
        }
        let tasks = state.withLock { $0.tasks[tid] ?? [] }
        c.push(.caughtUp(CaughtUp(threadID: tid, seq: last, openItems: open, tasks: tasks)))
        state.withLock { _ = $0.subscribed[c.id, default: []].insert(tid) }
    }

    /// Accept a message once per `client_msg_id`; its `seq`.
    func accept(_ tid: UUIDString, _ m: NewMessage) -> Int64 {
        if let seq = state.withLock({ $0.clientMsgIDs[m.clientMsgID] }) { return seq }
        let event = append(
            tid, "message.user",
            [
                "client_msg_id": .string(m.clientMsgID), "text": .string(m.text),
                "mode": .string((m.mode ?? .queue).rawValue),
            ])
        state.withLock { $0.clientMsgIDs[m.clientMsgID] = event.seq }
        return event.seq
    }

    var messageCount: Int { state.withLock { $0.clientMsgIDs.count } }

    // MARK: - Background tasks

    /// A task starts: listed, and `task.started` appended.
    func startTask(_ tid: UUIDString, _ taskID: String, notify: Bool = true, itemID: String? = nil, output: String = "")
    {
        let info = TaskInfo(
            taskID: taskID, title: "Task \(taskID)", command: "run \(taskID)", state: .running, notify: notify,
            startedAt: Timestamp(clock.now()), outputBytes: Int64(output.utf8.count))
        state.withLock {
            $0.tasks[tid, default: []].append(info)
            $0.taskOutputs[taskID] = output
        }
        var data: [String: JSONValue] = [
            "task_id": .string(taskID), "title": .string(info.title), "command": .string(info.command),
            "notify": .bool(notify),
        ]
        if let itemID { data["item_id"] = .string(itemID) }
        append(tid, "task.started", .object(data))
    }

    /// A task ends: its listing changes, and `task.ended` is appended.
    func endTask(
        _ tid: UUIDString, _ taskID: String, _ status: TaskEndStatus, exitCode: Int? = nil, by: TaskStoppedBy? = nil
    ) {
        let now = Timestamp(clock.now())
        let started = state.withLock { s -> Timestamp? in
            guard let i = s.tasks[tid]?.firstIndex(where: { $0.taskID == taskID }) else { return nil }
            s.tasks[tid]![i].state = status.taskState
            s.tasks[tid]![i].exitCode = exitCode
            s.tasks[tid]![i].endedAt = now
            return s.tasks[tid]![i].startedAt
        }
        let ms = started.map { now.millisecondsSince1970 - $0.millisecondsSince1970 } ?? 0
        var data: [String: JSONValue] = [
            "task_id": .string(taskID), "status": .string(status.rawValue), "duration_ms": .int(ms),
        ]
        if let exitCode { data["exit_code"] = .int(Int64(exitCode)) }
        if let by { data["stopped_by"] = .string(by.rawValue) }
        append(tid, "task.ended", .object(data))
    }

    private func taskRoute(_ method: String, _ tid: UUIDString?, _ rest: [String], _ query: [String: String])
        async throws
        -> (Int, [String: String], Data)
    {
        guard let tid, let thread = thread(tid) else { return (404, [:], errorBody("thread_not_found")) }
        guard thread.state == .active else { return (409, [:], errorBody("thread_not_active")) }
        if state.withLock({ $0.tasksUnavailable }) { return (503, [:], errorBody("unavailable")) }
        let tasks = state.withLock { $0.tasks[tid] ?? [] }
        switch (method, rest.count) {
        case ("GET", 0):
            if state.withLock({ $0.holdTaskLists }) { _ = try await taskListGate.pop() }
            return (200, [:], encoded(TaskList(tasks: tasks)))
        case ("GET", 2) where rest[1] == "output":
            guard let task = tasks.first(where: { $0.taskID == rest[0] }) else {
                return (404, [:], errorBody("not_found"))
            }
            let log = Array(state.withLock { $0.taskOutputs[task.taskID] ?? "" }.utf8)
            let limit = Int(min(Int64(query["limit"] ?? "") ?? taskOutputDefaultBytes, taskOutputMaxBytes))
            let start = query["offset"].flatMap { Int($0) }.map { min($0, log.count) } ?? max(0, log.count - limit)
            let end = min(log.count, start + limit)
            return (
                200, [:],
                encoded(
                    TaskOutput(
                        taskID: task.taskID, text: String(decoding: log[start..<end], as: UTF8.self),
                        offset: Int64(start),
                        nextOffset: Int64(end), totalBytes: Int64(log.count), state: task.state, exitCode: task.exitCode
                    ))
            )
        case ("POST", 2) where rest[1] == "stop":
            guard let task = tasks.first(where: { $0.taskID == rest[0] }) else {
                return (404, [:], errorBody("not_found"))
            }
            if task.state == .running { endTask(tid, task.taskID, .stopped, by: .user) }
            let now = state.withLock { $0.tasks[tid]!.first { $0.taskID == task.taskID }! }
            return (200, [:], encoded(TaskStopped(task: now)))
        default:
            return (404, [:], errorBody("not_found"))
        }
    }

    // MARK: - HTTP

    func releaseRefresh() { refreshGate.push(0) }

    private func issue() -> Data {
        let (access, refresh) = state.withLock { s -> (String, String) in
            s.tokenCounter += 1
            let a = "at-\(s.tokenCounter)"
            let r = "rt-\(s.tokenCounter)"
            s.accessTokens.insert(a)
            s.refreshTokens.insert(r)
            return (a, r)
        }
        return json([
            "access_token": .string(access), "refresh_token": .string(refresh), "token_type": "bearer",
            // `expires_at` on a server clock an hour off this device's, so a
            // test can tell which of the two the client used.
            "expires_in": 3600, "expires_at": .int(clock.unixSeconds() + 7200),
            "user": ["id": .string(userID.rawValue), "email": "dev@example.test"],
        ])
    }

    /// The bearer token of the newest session.
    var newestAccessToken: String { state.withLock { "at-\($0.tokenCounter)" } }

    func http(_ request: URLRequest) async throws -> (Int, [String: String], Data) {
        let url = request.url!
        let parts = URLComponents(url: url, resolvingAgainstBaseURL: false)!
        let query = Dictionary(
            (parts.queryItems ?? []).map { ($0.name, $0.value ?? "") }, uniquingKeysWith: { a, _ in a })
        let method = request.httpMethod ?? "GET"
        let path = parts.path
        let body = request.httpBody.flatMap { try? JSONValue(data: $0) } ?? .null

        if url.host == "supabase.test" {
            if path == "/auth/v1/token" && query["grant_type"] == "password" {
                guard body.objectValue?["password"]?.stringValue == "pw-dev" else {
                    return (400, [:], json(["msg": "Invalid login credentials"]))
                }
                return (200, [:], issue())
            }
            if path == "/auth/v1/token" && query["grant_type"] == "refresh_token" {
                let mode = state.withLock { s -> RefreshMode in
                    s.refreshCount += 1
                    return s.refreshMode
                }
                log("auth refresh")
                switch mode {
                case .network: throw URLError(.notConnectedToInternet)
                case .refuse(let status): return (status, [:], json(["msg": "Invalid Refresh Token: Already Used"]))
                case .gated: _ = try await refreshGate.pop()
                case .ok: break
                }
                let token = body.objectValue?["refresh_token"]?.stringValue ?? ""
                guard state.withLock({ $0.refreshTokens.remove(token) != nil }) else {
                    return (400, [:], json(["msg": "Invalid Refresh Token: Already Used"]))
                }
                return (200, [:], issue())
            }
            if path == "/auth/v1/logout" { return (204, [:], Data()) }
            return (404, [:], Data())
        }

        log("http \(method) \(APIClient.template(path))")
        let bearer = String((request.value(forHTTPHeaderField: "Authorization") ?? "").dropFirst("Bearer ".count))
        let (valid, forced, check) = state.withLock { s in
            (s.accessTokens.contains(bearer), s.force401Once.remove(path) != nil, s.keychainCheck)
        }
        if let check, !check(bearer) { state.withLock { $0.tokenUseViolations += 1 } }
        let always401 = state.withLock { s in s.always401Suffixes.contains { path.hasSuffix($0) } }
        guard valid, !forced, !always401 else { return (401, [:], errorBody("unauthorized")) }

        let segments = path.split(separator: "/").map(String.init)
        let route =
            method + " "
            + segments.enumerated().map { i, s in i == 2 && UUIDString(s) != nil ? "{id}" : s }.joined(separator: "/")
        let pathID = segments.count > 2 ? UUIDString(segments[2]) : nil
        switch route {
        case "GET v1/threads":
            if let status = state.withLock({ $0.listFailure }) { return (status, [:], errorBody("internal")) }
            // The list as it is when the request arrives, answered when released.
            let threads = state.withLock { Array($0.threads.values) }.sorted { $0.lastActivityAt > $1.lastActivityAt }
            if state.withLock({ $0.holdLists }) { _ = try await listGate.pop() }
            return (200, [:], encoded(ThreadList(threads: threads)))
        case "POST v1/threads":
            guard let create = try? NanodeJSON.decode(CreateThreadRequest.self, from: request.httpBody ?? Data()) else {
                return (400, [:], errorBody("invalid_request"))
            }
            if let failure = state.withLock({ $0.createFailure }) { return (failure.0, [:], errorBody(failure.1)) }
            if state.withLock({ $0.takeAll || $0.takenIDs.contains(create.id) }) {
                return (409, [:], errorBody("thread_id_taken"))
            }
            if let existing = thread(create.id) { return (200, [:], encoded(existing)) }
            let now = Timestamp(clock.now())
            state.withLock {
                $0.threads[create.id] = NanodeThread(
                    id: create.id, title: create.title ?? create.message?.text ?? "New thread", repo: create.repo,
                    model: create.model ?? "m", state: .waking, rev: 1, lastSeq: 0, lastReadSeq: 0, lastActivityAt: now,
                    createdAt: now)
                $0.events[create.id] = []
            }
            append(create.id, "thread.created", ["title": .string(create.title ?? "New thread"), "model": "m"])
            if let message = create.message { _ = accept(create.id, message) }
            return (201, [:], encoded(thread(create.id)!))
        case "PATCH v1/threads/{id}":
            guard let tid = pathID, thread(tid) != nil else { return (404, [:], errorBody("thread_not_found")) }
            guard let patch = try? NanodeJSON.decode(PatchThreadRequest.self, from: request.httpBody ?? Data()) else {
                return (400, [:], errorBody("invalid_request"))
            }
            let patched = state.withLock { s -> NanodeThread in
                var t = s.threads[tid]!
                if let title = patch.title { t.title = title }
                if let archived = patch.archived { t.archived = archived }
                // Set together: a model alone runs at its default.
                if let model = patch.model {
                    t.model = model
                    t.effort = patch.effort
                } else if let effort = patch.effort {
                    t.effort = effort
                }
                t.rev += 1
                s.threads[tid] = t
                return t
            }
            return (200, [:], encoded(patched))
        case "GET v1/threads/{id}/events":
            guard let tid = pathID, let all = state.withLock({ $0.events[tid] }) else {
                return (404, [:], errorBody("thread_not_found"))
            }
            if let status = state.withLock({ $0.eventsFailure }) { return (status, [:], errorBody("internal")) }
            let limit = min(max(Int(query["limit"] ?? "") ?? 500, 1), 2000)
            let page: [Event]
            if let before = query["before_seq"].flatMap({ Int64($0) }) {
                page = Array(all.filter { $0.seq < before }.suffix(limit))
            } else {
                let after = query["after_seq"].flatMap { Int64($0) } ?? 0
                page = Array(all.filter { $0.seq > after }.prefix(limit))
            }
            return (200, [:], encoded(EventsPage(events: page, lastSeq: all.last?.seq ?? 0)))
        case "POST v1/threads/{id}/messages":
            if state.withLock({ $0.messagesHTTPDown }) { throw URLError(.notConnectedToInternet) }
            guard let tid = pathID, thread(tid) != nil else { return (404, [:], errorBody("thread_not_found")) }
            if let failure = state.withLock({ $0.sendFailure }) { return (failure.0, [:], errorBody(failure.1)) }
            guard let m = try? NanodeJSON.decode(NewMessage.self, from: request.httpBody ?? Data()) else {
                return (400, [:], errorBody("invalid_request"))
            }
            return (202, [:], encoded(MessageAccepted(seq: accept(tid, m))))
        case "PUT v1/threads/{id}/read":
            let fail = state.withLock { s -> Bool in
                guard s.readFailures > 0 else { return false }
                s.readFailures -= 1
                return true
            }
            return fail ? (500, [:], errorBody("internal")) : (204, [:], Data())
        case "GET v1/me":
            let down = state.withLock { s -> Bool in
                guard s.meNetworkFailures > 0 else { return false }
                s.meNetworkFailures -= 1
                return true
            }
            if down { throw URLError(.notConnectedToInternet) }
            if let e = state.withLock({ $0.meError }) { return (e.0, [:], errorBody(e.1)) }
            return (
                200, [:],
                encoded(Me(userID: userID, settings: Settings(defaultModel: "m"), limits: Limits(maxActiveThreads: 10)))
            )
        case _ where segments.count >= 4 && segments[1] == "threads" && segments[3] == "tasks":
            return try await taskRoute(method, pathID, Array(segments.dropFirst(4)), query)
        case _ where method == "DELETE" && segments.prefix(2) == ["v1", "devices"]:
            return (204, [:], Data())
        default:
            return (404, [:], errorBody("not_found"))
        }
    }
}
