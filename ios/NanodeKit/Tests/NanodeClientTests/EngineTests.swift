import Foundation
import NanodeProto
import NanodeSync
import Synchronization
import Testing

@testable import NanodeClient

/// One signed-in client against a ``FakeServer``, on a hand-driven clock.
struct Harness {
    let clock = ManualClock()
    let server: FakeServer
    let keychain = InMemoryKeychain()
    let auth: AuthSession
    let api: APIClient
    let store: Store
    var options = EngineOptions()

    init(store: Store? = nil, configure: (inout EngineOptions) -> Void = { _ in }) async throws {
        server = FakeServer(clock: clock)
        auth = AuthSession(config: server.config, keychain: keychain, http: server.httpTransport, clock: clock)
        api = APIClient(config: server.config, auth: auth, http: server.httpTransport, clock: clock)
        self.store = try store ?? Store()
        options.streamingInterval = .zero
        options.readDelay = .zero
        configure(&options)
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
    }

    func engine() -> (SyncEngine, Collector) {
        let engine = SyncEngine(
            config: server.config, auth: auth, api: api, store: store, deviceID: "00000000-0000-0000-0000-0000000000d1",
            socket: server.transport, clock: clock, options: options)
        return (engine, Collector(engine.updates))
    }

    /// Seed the store with the server's first `n` events of `tid`.
    func storeFirst(_ n: Int, of tid: UUIDString) throws {
        try store.upsertThread(server.thread(tid)!)
        try store.apply(events: Array(server.events(tid).prefix(n)), threadID: tid)
    }

    func storedSeqs(_ tid: UUIDString) throws -> [Int64] { try store.allEvents(tid).map(\.seq) }

    func waitLive(_ engine: SyncEngine, _ tid: UUIDString? = nil) async throws {
        try await eventually("connected") { await engine.connectionState == .connected }
        if let tid {
            try await eventually("caught up") { await engine.snapshot(threadID: tid)?.phase == .live }
        }
    }

    /// Wait for the engine to be backing off, then move the clock past it.
    func reconnect(_ engine: SyncEngine) async throws {
        try await eventually("waiting to reconnect") {
            if case .waiting = await engine.connectionState { return true }
            return false
        }
        clock.advance(by: .seconds(16))
    }
}

@Suite struct EngineTests {
    @Test func theOpeningSequence() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 3)
        try h.storeFirst(2, of: tid)
        let (engine, _) = h.engine()
        await engine.open(tid)
        let id = await engine.send(threadID: tid, text: "hello")
        await engine.start()
        try await h.waitLive(engine, tid)
        try await eventually("acked") { await engine.snapshot(threadID: tid)?.outbox.isEmpty == true }
        let trace = h.server.trace.filter { !$0.hasPrefix("auth") }
        #expect(
            Array(trace.prefix(5)) == [
                "ws connect", "ws> presence foreground", "http GET /v1/threads", "ws> subscribe 2", "ws> send \(id)",
            ])
        #expect(
            h.server.transport.lastURL?.absoluteString
                == "ws://nanode.test/v1/ws?device_id=00000000-0000-0000-0000-0000000000d1")
        #expect(h.server.transport.connections[0].headers["Authorization"] == "Bearer at-1")
        try await eventually("stored 1…4") { try h.storedSeqs(tid) == [1, 2, 3, 4] }
        #expect(try await engine.verify(tid).ok)
        let snapshot = try #require(await engine.snapshot(threadID: tid))
        #expect(snapshot.events.map(\.seq) == [1, 2, 3, 4])
        #expect(snapshot.thread?.lastSeq == 4)
        await engine.stop()
    }

    @Test func aDropMidReplayResumesFromLastApplied() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 10)
        try h.storeFirst(2, of: tid)
        h.server.update { $0.dropAfterReplayEvents = 3 }
        let (engine, updates) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await h.reconnect(engine)
        try await h.waitLive(engine, tid)
        #expect(h.server.subscribes(tid) == [2, 5])
        #expect(try h.storedSeqs(tid) == Array(1...10))
        let report = try await engine.verify(tid)
        #expect(report.ok, "\(report)")
        #expect(report.storedRange == 1...10)
        // Every applied event reached the interface once, in order.
        #expect(updates.appended.map(\.seq) == Array(3...10))
        await engine.stop()
    }

    @Test func aReplayIsStoredAndShownABatchAtATime() async throws {
        let h = try await Harness { $0.replayBatch = 4 }
        let tid = h.server.addThread(events: 12)
        try h.storeFirst(2, of: tid)
        let (engine, updates) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await h.waitLive(engine)
        try await eventually("caught up") {
            updates.all.contains { if case .live = $0 { true } else { false } }
        }
        let batches = updates.all.compactMap { update -> [Int64]? in
            if case .eventsAppended(tid, let events) = update { events.map(\.seq) } else { nil }
        }
        #expect(batches == [[3, 4, 5, 6], [7, 8, 9, 10], [11, 12]])
        #expect(try h.storedSeqs(tid) == Array(1...12))
        await engine.stop()
    }

    /// Nothing is shown, or counted as applied, that the store did not take.
    @Test func aBatchTheStoreRefusesIsReplayedAgain() async throws {
        let h = try await Harness { $0.replayBatch = 4 }
        let tid = h.server.addThread(events: 10)
        try h.storeFirst(2, of: tid)
        let (engine, updates) = h.engine()
        await engine.open(tid)
        h.store.failAfterEventInsert = true
        await engine.start()
        try await eventually("waiting to reconnect") {
            if case .waiting = await engine.connectionState { true } else { false }
        }
        #expect(updates.appended.isEmpty)
        #expect(await engine.snapshot(threadID: tid)?.lastApplied == 2)
        #expect(try h.storedSeqs(tid) == [1, 2])
        h.store.failAfterEventInsert = false
        try await h.reconnect(engine)
        try await h.waitLive(engine, tid)
        #expect(h.server.subscribes(tid) == [2, 2])
        try await eventually("shown once") { updates.appended.map(\.seq) == Array(3...10) }
        #expect(try h.storedSeqs(tid) == Array(1...10))
        await engine.stop()
    }

    @Test func aDropMidStreamResumesAndTheItemEndsWithItsFinalText() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 3)
        try h.storeFirst(3, of: tid)
        let (engine, updates) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await h.waitLive(engine, tid)
        h.server.itemStarted(tid, "it_1")
        h.server.delta(tid, "it_1", offset: 0, "Hel")
        h.server.delta(tid, "it_1", offset: 3, "lo")
        try await eventually("streamed") { updates.streaming.last?.text == "Hello" }
        h.server.dropSockets()
        // While the socket is down: more text, then the item and turn end.
        h.server.delta(tid, "it_1", offset: 5, " world")
        h.server.itemCompleted(tid, "it_1", text: "Hello world")
        h.server.append(tid, "notice", ["level": "info", "code": "extension_notify", "message": "done"])
        try await h.reconnect(engine)
        try await h.waitLive(engine, tid)
        #expect(h.server.subscribes(tid) == [3, 4])
        try await eventually("stored 1…6") { try h.storedSeqs(tid) == Array(1...6) }
        #expect(try await engine.verify(tid).ok)
        let snapshot = try #require(await engine.snapshot(threadID: tid))
        #expect(snapshot.streaming.isEmpty)
        let completed = snapshot.events.first { $0.type == "item.completed" }
        if case .itemCompleted(let item) = completed?.body, case .agentMessage(let text) = item.detail {
            #expect(text == "Hello world")
        } else {
            Issue.record("no item.completed")
        }
        #expect(updates.appended.map(\.seq) == [4, 5, 6])
        await engine.stop()
    }

    @Test func aSnapshotAfterReconnectSetsTheHeldText() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        try h.storeFirst(1, of: tid)
        let (engine, updates) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await h.waitLive(engine, tid)
        h.server.itemStarted(tid, "it_1")
        h.server.delta(tid, "it_1", offset: 0, "One")
        try await eventually("streamed") { updates.streaming.last?.text == "One" }
        h.server.dropSockets()
        h.server.delta(tid, "it_1", offset: 3, ", two")
        try await h.reconnect(engine)
        try await h.waitLive(engine, tid)
        try await eventually("snapshot text") { updates.streaming.last?.text == "One, two" }
        #expect(
            await engine.snapshot(threadID: tid)?.streaming == [
                StreamingText(itemID: "it_1", kind: .text, text: "One, two", base: 0)
            ])
        // Live deltas continue from there.
        h.server.delta(tid, "it_1", offset: 8, ", three")
        try await eventually("more") { updates.streaming.last?.text == "One, two, three" }
        await engine.stop()
    }

    @Test func aGapResubscribesFromLastApplied() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 3)
        try h.storeFirst(3, of: tid)
        let (engine, _) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await h.waitLive(engine, tid)
        h.server.current?.push(.event(ev(tid, 5)))
        try await eventually("resubscribed") { h.server.subscribes(tid) == [3, 3] }
        try await h.waitLive(engine, tid)
        #expect(try h.storedSeqs(tid) == [1, 2, 3])
        await engine.stop()
    }

    @Test func resyncPagesThenSubscribesAgain() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 10)
        try h.storeFirst(2, of: tid)
        h.server.update { $0.resyncThreshold = 3 }
        let (engine, _) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await eventually("subscribed again") { h.server.subscribes(tid) == [2, 10] }
        try await h.waitLive(engine, tid)
        #expect(h.server.trace.contains("http GET /v1/threads/{id}/events"))
        #expect(try h.storedSeqs(tid) == Array(1...10))
        #expect(try await engine.verify(tid).ok)
        await engine.stop()
    }

    @Test func aResyncTooLargeStartsFromTheLatest() async throws {
        let h = try await Harness { $0.resyncDropThreshold = 5 }
        let tid = h.server.addThread(events: 10)
        try h.storeFirst(2, of: tid)
        h.server.update { $0.resyncThreshold = 3 }
        let (engine, updates) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await eventually("subscribed from the latest") { h.server.subscribes(tid) == [2, nil] }
        try await h.waitLive(engine, tid)
        // Caught up with nothing held: the newest page is fetched by itself.
        try await eventually("newest page") { try h.storedSeqs(tid) == Array(1...10) }
        #expect(await engine.snapshot(threadID: tid)?.events.map(\.seq) == Array(1...10))
        try await eventually("shown") {
            updates.all.contains { if case .eventsPrepended(_, let e, false) = $0 { e.count == 10 } else { false } }
        }
        #expect(try await engine.verify(tid).ok)
        await engine.stop()
    }

    @Test func theOutboxResendsWithTheSameIDAfterADropAndClearsOnAck() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        let (engine, updates) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        h.server.update { $0.ackSends = false }
        let id = await engine.send(threadID: tid, text: "hi")
        try await eventually("sent") { h.server.sent("send").count == 1 }
        #expect(await engine.snapshot(threadID: tid) == nil)
        // The ack is lost with the socket; HTTP is down too, so the resend
        // goes on the next socket.
        h.server.update {
            $0.ackSends = true
            $0.messagesHTTPDown = true
        }
        h.server.dropSockets()
        try await h.reconnect(engine)
        try await eventually("acked") {
            updates.all.last { if case .outbox(tid, _) = $0 { true } else { false } }
                == .outbox(threadID: tid, rows: [])
        }
        let sockets = h.server.transport.connections
        #expect(sockets.count == 2)
        for socket in sockets {
            #expect(socket.sentMessages.map(\.op) == ["presence", "send"])
            #expect(h.sentIDs(socket) == [id])
        }
        let posted = h.server.httpTransport.requests.filter { $0.url?.path.hasSuffix("/messages") == true }
            .compactMap { $0.httpBody.flatMap { try? NanodeJSON.decode(NewMessage.self, from: $0) }?.clientMsgID }
        #expect(posted.allSatisfy { $0 == id })
        #expect(h.server.messageCount == 1)
        #expect(h.server.acceptedOrder == [id])
        #expect(try h.store.outboxRows().isEmpty)
        await engine.stop()
    }

    @Test func noAckInTenSecondsSendsAgain() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        h.server.update { $0.ackSends = false }
        _ = await engine.send(threadID: tid, text: "hi")
        try await eventually("sent") { h.server.sent("send").count == 1 }
        try await eventually("ack timer") { h.clock.deadlines.contains(.seconds(10)) }
        h.clock.advance(by: .seconds(9))
        await settle()
        #expect(h.server.sent("send").count == 1)
        h.clock.advance(by: .seconds(1))
        try await eventually("sent again") { h.server.sent("send").count == 2 }
        h.server.update { $0.ackSends = true }
        try await eventually("ack timer") { h.clock.deadlines.contains(.seconds(10)) }
        h.clock.advance(by: .seconds(10))
        try await eventually("acked") { try h.store.outboxRows().isEmpty }
        #expect(h.server.messageCount == 1)
        await engine.stop()
    }

    @Test func aRefusalThatWillNotChangeMarksTheRowFailed() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        h.server.update { $0.sendFailure = (400, "invalid_request") }
        let id = await engine.send(threadID: tid, text: "hi")
        try await eventually("failed") { try h.store.outboxRows().first?.isFailed == true }
        #expect(try h.store.outboxRows().first?.state == .failed(code: .invalidRequest, message: "no"))
        h.server.update { $0.sendFailure = nil }
        await engine.retryOutbox(clientMsgID: id)
        try await eventually("sent") { try h.store.outboxRows().isEmpty }
        // A message over 128 KiB fails at once, without a request.
        let big = await engine.send(threadID: tid, text: String(repeating: "x", count: 128 * 1024 + 1))
        #expect(try h.store.outboxRows().map(\.clientMsgID) == [big])
        #expect(
            try h.store.outboxRows().first?.state
                == .failed(code: .payloadTooLarge, message: "The message is over 128 KiB."))
        await engine.discardOutbox(clientMsgID: big)
        #expect(try h.store.outboxRows().isEmpty)
        await engine.stop()
    }

    @Test func theOutboxGoesOverHTTPWhileTheSocketIsDown() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        h.server.update { $0.socketsRefused = true }
        let (engine, _) = h.engine()
        await engine.start()
        try await eventually("waiting") {
            if case .waiting = await engine.connectionState { return true }
            return false
        }
        _ = await engine.send(threadID: tid, text: "offline-ish")
        try await eventually("posted") { try h.store.outboxRows().isEmpty }
        #expect(h.server.trace.contains("http POST /v1/threads/{id}/messages"))
        #expect(h.server.messageCount == 1)
        await engine.stop()
    }

    /// A killed app: the old engine is never stopped, it just stops doing
    /// anything (every call it makes hangs), and a new process opens the
    /// same store file with a session restored from the Keychain.
    @Test func aKillAndRelaunchResumesFromTheStoredPosition() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("nanode-relaunch-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let h = try await Harness()
        let file = root.appendingPathComponent("s.sqlite")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let tid = h.server.addThread(events: 3)
        let kill = Killswitch()
        let http1 = KillableHTTP(h.server.httpTransport, kill)
        let auth1 = AuthSession(config: h.server.config, keychain: h.keychain, http: http1, clock: h.clock)
        try await auth1.restore()
        let first = try Store(url: file)
        let engine1 = SyncEngine(
            config: h.server.config, auth: auth1,
            api: APIClient(config: h.server.config, auth: auth1, http: http1, clock: h.clock), store: first,
            deviceID: "00000000-0000-0000-0000-0000000000d1",
            socket: KillableSocket(h.server.transport, kill), clock: h.clock, options: h.options)
        await engine1.open(tid)
        await engine1.start()
        try await h.waitLive(engine1, tid)
        try await eventually("latest") { await engine1.snapshot(threadID: tid)?.lastApplied == 3 }
        h.server.append(tid, "notice", ["level": "info", "code": "extension_notify", "message": "4"])
        h.server.update { $0.ackSends = false }
        let pending = await engine1.send(threadID: tid, text: "unacked")
        try await eventually("applied 5") { try first.thread(tid)?.lastApplied == 5 }
        // Killed: nothing is closed, flushed or stopped.
        kill.kill()
        h.server.append(tid, "notice", ["level": "info", "code": "extension_notify", "message": "6"])
        h.server.update { $0.ackSends = true }

        let auth2 = AuthSession(
            config: h.server.config, keychain: h.keychain, http: h.server.httpTransport, clock: h.clock)
        #expect(try await auth2.restore()?.userID == h.server.userID)
        let second = try Store(url: file)
        let engine2 = SyncEngine(
            config: h.server.config, auth: auth2,
            api: APIClient(config: h.server.config, auth: auth2, http: h.server.httpTransport, clock: h.clock),
            store: second, deviceID: "00000000-0000-0000-0000-0000000000d1", socket: h.server.transport, clock: h.clock,
            options: h.options)
        await engine2.open(tid)
        #expect(await engine2.snapshot(threadID: tid)?.events.map(\.seq) == [1, 2, 3, 4, 5])
        await engine2.start()
        try await h.waitLive(engine2, tid)
        try await eventually("resent and acked") { try second.outboxRows().isEmpty }
        #expect(h.server.subscribes(tid).last == 5)
        let sends = h.server.sent("send").compactMap { m -> String? in
            if case .send(let s) = m { return s.clientMsgID }
            return nil
        }
        #expect(sends == [pending, pending])
        #expect(h.server.messageCount == 1)
        try await eventually("stored 1…6") { try second.allEvents(tid).map(\.seq) == Array(1...6) }
        #expect(try await engine2.verify(tid).ok)
        await engine2.stop()
        _ = engine1  // abandoned, never stopped
    }

    @Test func close4401RefreshesThenReconnectsAtOnce() async throws {
        let h = try await Harness()
        h.server.update { $0.closeOnConnect = [4401] }
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        #expect(h.server.refreshCount == 1)
        #expect(h.server.transport.connections.map { $0.headers["Authorization"] } == ["Bearer at-1", "Bearer at-2"])
        await engine.stop()
    }

    @Test func threeCloses4401InARowEndTheSession() async throws {
        let h = try await Harness()
        h.server.update { $0.closeOnConnect = [4401, 4401, 4401] }
        let (engine, updates) = h.engine()
        await engine.start()
        try await eventually("ended") { updates.ended == .signInAgain }
        #expect(h.server.transport.connections.count == 3)
        #expect(h.server.refreshCount == 2)
        #expect(await engine.connectionState == .signedOut)
        #expect(await h.auth.user == nil)
    }

    @Test(arguments: [(409, "account_deleting", SessionEndReason.accountDeleting), (403, "not_allowed", .notAllowed)])
    func close4403AsksWhoAndEndsTheSession(status: Int, code: String, reason: SessionEndReason) async throws {
        let h = try await Harness()
        h.server.update {
            $0.closeOnConnect = [4403]
            $0.meError = (status, code)
        }
        let (engine, updates) = h.engine()
        await engine.start()
        try await eventually("ended") { updates.ended != nil }
        #expect(updates.ended == reason)
        #expect(h.server.trace.contains("http GET /v1/me"))
        h.clock.advance(by: .seconds(60))
        await settle()
        #expect(h.server.transport.connections.count == 1)
        #expect(await engine.connectionState == .signedOut)
    }

    @Test func close4409WaitsForTheForeground() async throws {
        let h = try await Harness()
        h.server.update { $0.closeOnConnect = [4409] }
        let (engine, _) = h.engine()
        await engine.start()
        try await eventually("replaced") { await engine.connectionState == .replaced }
        h.clock.advance(by: .seconds(60))
        await settle()
        #expect(h.server.transport.connections.count == 1)
        await engine.setForeground(true)
        try await h.waitLive(engine)
        #expect(h.server.transport.connections.count == 2)
        await engine.stop()
    }

    @Test func close4400StopsAndReports() async throws {
        let h = try await Harness()
        h.server.update { $0.closeOnConnect = [4400] }
        let (engine, updates) = h.engine()
        await engine.start()
        try await eventually("refused") { await engine.connectionState == .refused(closeCode: 4400) }
        // The update is delivered on its stream a moment after the state is set.
        try await eventually("reported") {
            updates.all.contains { if case .failure("socket", _) = $0 { true } else { false } }
        }
        h.clock.advance(by: .seconds(60))
        await settle()
        #expect(h.server.transport.connections.count == 1)
    }

    @Test func close4429BacksOffFromTheTop() async throws {
        let h = try await Harness()
        h.server.update { $0.closeOnConnect = [4429] }
        let (engine, _) = h.engine()
        await engine.start()
        try await eventually("waiting") {
            if case .waiting(_, let delay) = await engine.connectionState { return delay >= .milliseconds(7500) }
            return false
        }
        h.clock.advance(by: .seconds(16))
        try await h.waitLive(engine)
        await engine.stop()
    }

    @Test func threadPatchesApplyByRev() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        let (engine, updates) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        let held = try #require(await engine.currentThreads().first)
        var older = held
        older.rev -= 1
        older.title = "stale"
        h.server.current?.push(.threadPatch(.full(older)))
        var newer = held
        newer.rev += 1
        newer.title = "newer"
        h.server.current?.push(.threadPatch(.full(newer)))
        try await eventually("newer") { await engine.currentThreads().first?.title == "newer" }
        #expect(!updates.all.contains { if case .threads(let l) = $0 { l.first?.title == "stale" } else { false } })
        #expect(try h.store.thread(tid)?.thread?.title == "newer")
        h.server.current?.push(.threadPatch(.deleted(threadID: tid, rev: newer.rev + 1)))
        try await eventually("removed") { await engine.currentThreads().isEmpty }
        #expect(updates.all.contains(.threadRemoved(tid)))
        #expect(try h.store.thread(tid) == nil)
        await engine.stop()
    }

    @Test func aModelChangeShowsAsTheServerAnswersIt() async throws {
        let h = try await Harness()
        let tid = h.server.addThread()
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        try await eventually("listed") { await engine.currentThreads().first?.id == tid }
        try await engine.changeModel(tid, model: "fast", effort: "low")
        let changed = try #require(await engine.currentThreads().first)
        #expect(changed.model == "fast" && changed.effort == "low")
        #expect(try h.store.thread(tid)?.thread?.model == "fast")
        // A model alone is sent without an effort: it runs at its default.
        try await engine.changeModel(tid, model: "m", effort: nil)
        #expect(await engine.currentThreads().first?.effort == nil)
        let body = try #require(h.server.httpTransport.requests.last { $0.httpMethod == "PATCH" }?.httpBody)
        #expect(try JSONValue(data: body) == ["model": "m"])
        await engine.stop()
    }

    @Test func aThreadCreatedHereShowsAtOnceThenBecomesTheServers() async throws {
        let h = try await Harness()
        let (engine, _) = h.engine()
        let tid = await engine.createThread(repo: RepoRef(owner: "acme", name: "web"), title: nil, message: "Fix it")
        let pending = try #require(await engine.currentThreads().first)
        #expect(pending.id == tid)
        #expect(pending.state == .pendingCreate)
        #expect(pending.title == "Fix it")
        await engine.open(tid)
        await engine.start()
        try await h.waitLive(engine, tid)
        try await eventually("created") { await engine.currentThreads().first?.state == .waking }
        #expect(h.server.subscribes(tid) == [0])
        try await eventually("history") {
            await engine.snapshot(threadID: tid)?.events.map(\.type) == ["thread.created", "message.user"]
        }
        #expect(try h.store.outboxRows().isEmpty)
        #expect(h.server.messageCount == 1)
        await engine.stop()
    }

    @Test func aTakenThreadIDIsReplacedOnce() async throws {
        let h = try await Harness()
        let (engine, updates) = h.engine()
        let tid = await engine.createThread(title: "x")
        h.server.update { _ = $0.takenIDs.insert(tid) }
        await engine.start()
        try await eventually("created") { await engine.currentThreads().first.map { $0.state == .waking } == true }
        let created = try #require(await engine.currentThreads().first)
        #expect(created.id != tid)
        #expect(updates.all.contains(.threadRemoved(tid)))
        await engine.stop()
    }

    @Test func pingsGoOutAndSilenceIsALostConnection() async throws {
        let h = try await Harness()
        h.server.update { $0.answerPings = false }
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        h.clock.advance(by: .seconds(20))
        try await eventually("ping") { h.server.sent("ping").count == 1 }
        h.clock.advance(by: .seconds(24))
        await settle()
        #expect(await engine.connectionState == .connected)
        h.clock.advance(by: .seconds(1))
        try await h.reconnect(engine)
        try await h.waitLive(engine)
        #expect(h.server.transport.connections.count == 2)
        await engine.stop()
    }

    @Test func theBackgroundSendsPresenceThenCloses() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        await engine.setVisibleThread(tid)
        await engine.setForeground(false)
        let first = try #require(h.server.transport.connections.first)
        #expect(first.closedByClient == 1000)
        let presences = first.sentMessages.compactMap { m -> Presence? in
            if case .presence(let p) = m { return p }
            return nil
        }
        #expect(
            presences == [
                Presence(state: .foreground), Presence(state: .foreground, threadID: tid), Presence(state: .background),
            ])
        #expect(await engine.connectionState == .idle)
        await engine.setForeground(true)
        try await h.waitLive(engine)
        await engine.stop()
    }

    @Test func aTokenRefreshIsSentOnTheSocket() async throws {
        let h = try await Harness {
            $0.pingInterval = .seconds(100_000)
            $0.silenceLimit = .seconds(100_000)
        }
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        // A minute before expiry (3600 s tokens).
        try await eventually("refresh timer") { h.clock.deadlines.contains(.seconds(3540)) }
        h.clock.advance(by: .seconds(3539))
        await settle()
        #expect(h.server.refreshCount == 0)
        h.clock.advance(by: .seconds(1))
        try await eventually("auth op") { h.server.trace.contains("ws> auth") }
        #expect(h.server.refreshCount == 1)
        let auths = h.server.sent("auth").compactMap { m -> String? in
            if case .auth(let a) = m { return a.token.value }
            return nil
        }
        #expect(auths == ["at-2"])
        await engine.stop()
    }

    @Test func loadOlderReadsTheStoreThenTheServer() async throws {
        let h = try await Harness {
            $0.openEventsLimit = 3
            $0.olderPageSize = 4
        }
        let tid = h.server.addThread(events: 12)
        // The store holds 6…12; memory gets 10…12.
        try h.store.upsertThread(h.server.thread(tid)!)
        try h.store.prepend(threadID: tid, events: Array(h.server.events(tid)[5...]), positionIfEmpty: 12)
        let (engine, _) = h.engine()
        await engine.open(tid)
        #expect(await engine.snapshot(threadID: tid)?.events.map(\.seq) == [10, 11, 12])
        #expect(await engine.snapshot(threadID: tid)?.hasOlder == true)
        await engine.loadOlder(tid)
        #expect(await engine.snapshot(threadID: tid)?.events.first?.seq == 6)
        #expect(!h.server.trace.contains("http GET /v1/threads/{id}/events"))
        await engine.loadOlder(tid)
        #expect(await engine.snapshot(threadID: tid)?.events.first?.seq == 2)
        await engine.loadOlder(tid)
        let snapshot = try #require(await engine.snapshot(threadID: tid))
        #expect(snapshot.events.map(\.seq) == Array(1...12))
        #expect(snapshot.hasOlder == false)
        #expect(try h.storedSeqs(tid) == Array(1...12))
    }

    /// The screen shows a spinner, and asks for nothing more, until the
    /// engine says the page came or did not.
    @Test func aFailedOlderPageIsSaidAndCanBeAskedAgain() async throws {
        let h = try await Harness { $0.openEventsLimit = 3 }
        let tid = h.server.addThread(events: 12)
        try h.store.upsertThread(h.server.thread(tid)!)
        try h.store.prepend(threadID: tid, events: Array(h.server.events(tid)[9...]), positionIfEmpty: 12)
        let (engine, updates) = h.engine()
        await engine.open(tid)
        h.server.update { $0.eventsFailure = 400 }
        await engine.loadOlder(tid)
        try await eventually("the end of the failed page") { updates.all.contains(.olderEventsFailed(threadID: tid)) }
        #expect(await engine.snapshot(threadID: tid)?.events.first?.seq == 10)
        h.server.update { $0.eventsFailure = nil }
        await engine.loadOlder(tid)
        #expect(await engine.snapshot(threadID: tid)?.events.map(\.seq) == Array(1...12))
        #expect(updates.all.filter { $0 == .olderEventsFailed(threadID: tid) }.count == 1)
    }

    @Test func verifyReportsTheFirstDifference() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 4)
        try h.storeFirst(3, of: tid)
        let (engine, _) = h.engine()
        #expect(try await engine.verify(tid).firstDifference == .missing(seq: 4))
        let other = h.server.addThread(events: 2)
        try h.store.upsertThread(h.server.thread(other)!)
        var changed = h.server.events(other)
        changed[1].data = ["changed": true]
        try h.store.apply(events: changed, threadID: other)
        #expect(try await engine.verify(other).firstDifference == .dataDiffers(seq: 2))
    }

    @Test func twoSubscribersSeeTheSameUpdates() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 2)
        let (engine, a) = h.engine()
        let b = Collector(engine.updates)
        await engine.open(tid)
        await engine.start()
        try await h.waitLive(engine, tid)
        h.server.append(tid, "notice", ["level": "info", "code": "extension_notify", "message": "3"])
        try await eventually("both") { a.appended.map(\.seq) == [3] && b.appended.map(\.seq) == [3] }
        await engine.stop()
    }

    @Test func streamingIsAtMostThirtyTimesASecondPerThread() async throws {
        let h = try await Harness { $0.streamingInterval = .milliseconds(34) }
        let tid = h.server.addThread(events: 1)
        try h.storeFirst(1, of: tid)
        let (engine, updates) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await h.waitLive(engine, tid)
        h.server.itemStarted(tid, "it_1")
        try await eventually("started") { updates.appended.count == 1 }
        // The first delta goes at once; the next ones wait for the interval
        // and go as one update with the whole held text.
        h.server.delta(tid, "it_1", offset: 0, "a")
        try await eventually("first") { updates.streaming.map(\.text) == ["a"] }
        h.server.delta(tid, "it_1", offset: 1, "b")
        h.server.delta(tid, "it_1", offset: 2, "c")
        try await eventually("throttle timer") { h.clock.deadlines.contains(.milliseconds(34)) }
        await settle()
        #expect(updates.streaming.map(\.text) == ["a"])
        h.clock.advance(by: .milliseconds(34))
        try await eventually("coalesced") { updates.streaming.map(\.text) == ["a", "abc"] }
        // A completed item's pending text is not sent.
        h.server.delta(tid, "it_1", offset: 3, "d")
        h.server.itemCompleted(tid, "it_1", text: "abcd")
        try await eventually("completed") { updates.appended.count == 2 }
        h.clock.advance(by: .milliseconds(34))
        await settle()
        #expect(updates.streaming.map(\.text) == ["a", "abc"])
        await engine.stop()
    }

    @Test func textsThatGrowTogetherAreOneUpdate() async throws {
        let h = try await Harness { $0.streamingInterval = .milliseconds(34) }
        let tid = h.server.addThread(events: 1)
        try h.storeFirst(1, of: tid)
        let (engine, updates) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await h.waitLive(engine, tid)
        h.server.itemStarted(tid, "it_1")
        h.server.itemStarted(tid, "it_2")
        h.server.delta(tid, "it_1", offset: 0, "a")
        try await eventually("first") { updates.streaming.map(\.text) == ["a"] }
        h.server.delta(tid, "it_2", offset: 0, "x")
        h.server.delta(tid, "it_1", offset: 1, "b")
        try await eventually("both held") {
            await engine.snapshot(threadID: tid)?.streaming.map(\.text) == ["ab", "x"]
        }
        h.clock.advance(by: .milliseconds(34))
        try await eventually("the second flush") { updates.streaming.count == 3 }
        let last = updates.all.last {
            if case .streaming = $0 { true } else if case .streamingTexts = $0 { true } else { false }
        }
        guard case .streamingTexts(tid, let texts) = last else {
            Issue.record("two updates for one flush")
            return
        }
        #expect(texts.map(\.itemID) == ["it_1", "it_2"] && texts.map(\.text) == ["ab", "x"])
        await engine.stop()
    }

    @Test func markReadIsCoalescedHighestWins() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 9)
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        for seq: Int64 in [3, 7, 5, 9, 2] { await engine.markRead(threadID: tid, seq: seq) }
        try await eventually("read") { h.server.reads.last == 9 }
        let seqs = h.server.reads
        // Never backwards, never twice; a lower one after a higher is not sent.
        #expect(seqs == seqs.sorted() && Set(seqs).count == seqs.count)
        #expect(seqs.first == 3)
        await engine.markRead(threadID: tid, seq: 4)
        await settle()
        #expect(h.server.reads == seqs)
        await engine.stop()
    }

    /// A turn of many events is one request a second, not one an event.
    @Test func aReadPositionWaitsForAHigherOne() async throws {
        let h = try await Harness { $0.readDelay = .seconds(1) }
        let tid = h.server.addThread(events: 9)
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        for seq: Int64 in [3, 5, 7] { await engine.markRead(threadID: tid, seq: seq) }
        try await eventually("the delay") { h.clock.deadlines.contains(.seconds(1)) }
        await settle()
        #expect(h.server.reads.isEmpty)
        // The wait is not begun again by each one, or a busy thread would
        // never be read.
        h.clock.advance(by: .milliseconds(600))
        await engine.markRead(threadID: tid, seq: 8)
        h.clock.advance(by: .milliseconds(400))
        try await eventually("the highest") { h.server.reads == [8] }
        await engine.markRead(threadID: tid, seq: 9)
        try await eventually("a second delay") { h.clock.deadlines.contains(.seconds(1)) }
        #expect(h.server.reads == [8])
        h.clock.advance(by: .seconds(1))
        try await eventually("the last one") { h.server.reads == [8, 9] }
        await engine.stop()
    }

    @Test func leavingSendsTheReadPositionAtOnce() async throws {
        let h = try await Harness { $0.readDelay = .seconds(1) }
        let closed = h.server.addThread(events: 4)
        let open = h.server.addThread(events: 6)
        let (engine, _) = h.engine()
        await engine.open(closed)
        await engine.start()
        try await h.waitLive(engine, closed)
        await engine.markRead(threadID: closed, seq: 4)
        await engine.close(closed)
        try await eventually("closing") { h.server.reads == [4] }
        await engine.open(open)
        await engine.markRead(threadID: open, seq: 6)
        await engine.setForeground(false)
        try await eventually("the background") { h.server.reads == [4, 6] }
        await engine.stop()
    }

    /// With no way to the server, it goes with the next connection.
    @Test func aReadPositionNotTakenGoesWithTheNextConnection() async throws {
        let h = try await Harness { $0.readDelay = .seconds(1) }
        let tid = h.server.addThread(events: 4)
        h.server.update { $0.readFailures = 3 }
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        await engine.markRead(threadID: tid, seq: 4)
        await engine.setForeground(false)
        try await eventually("a first try") { h.server.reads == [4] }
        await h.tick(3)
        #expect(h.server.reads == [4, 4, 4])
        await engine.setForeground(true)
        try await eventually("taken") { h.server.reads == [4, 4, 4, 4] }
        await engine.stop()
    }

    /// The list does not call a thread unread while its position waits.
    @Test func aThreadReadHereIsReadInTheListAtOnce() async throws {
        let h = try await Harness { $0.readDelay = .seconds(1) }
        let tid = h.server.addThread(events: 4)
        let (engine, updates) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        #expect(await engine.currentThreads().first?.lastReadSeq == 0)
        await engine.markRead(threadID: tid, seq: 4)
        try await eventually("read") {
            if case .threads(let list)? = updates.all.last { list.first?.lastReadSeq == 4 } else { false }
        }
        #expect(h.server.reads.isEmpty)
        await engine.stop()
    }
}

/// Stands for the process being killed: once set, everything a killable
/// transport is asked to do hangs (an abandoned engine does nothing more).
final class Killswitch: Sendable {
    private let on = Mutex(false)
    var isKilled: Bool { on.withLock { $0 } }
    func kill() { on.withLock { $0 = true } }
}

func hangForever() async throws -> Never {
    while true { try await Task.sleep(for: .seconds(3600)) }
}

final class KillableHTTP: HTTPTransport {
    let inner: any HTTPTransport
    let kill: Killswitch
    init(_ inner: any HTTPTransport, _ kill: Killswitch) {
        self.inner = inner
        self.kill = kill
    }
    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        if kill.isKilled { try await hangForever() }
        let answer = try await inner.send(request)
        if kill.isKilled { try await hangForever() }
        return answer
    }
}

final class KillableSocket: SocketTransport {
    final class Connection: SocketConnection {
        let inner: any SocketConnection
        let kill: Killswitch
        init(_ inner: any SocketConnection, _ kill: Killswitch) {
            self.inner = inner
            self.kill = kill
        }
        func receive() async throws -> SocketFrame {
            if kill.isKilled { try await hangForever() }
            let frame = try await inner.receive()
            if kill.isKilled { try await hangForever() }
            return frame
        }
        func send(text: String) { if !kill.isKilled { inner.send(text: text) } }
        func send(data: Data) { if !kill.isKilled { inner.send(data: data) } }
        func close(code: Int) { if !kill.isKilled { inner.close(code: code) } }
    }

    let inner: any SocketTransport
    let kill: Killswitch
    init(_ inner: any SocketTransport, _ kill: Killswitch) {
        self.inner = inner
        self.kill = kill
    }
    func connect(url: URL, headers: [String: String]) async throws -> any SocketConnection {
        if kill.isKilled { try await hangForever() }
        return Connection(try await inner.connect(url: url, headers: headers), kill)
    }
}
