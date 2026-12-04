import Foundation
import NanodeProto
import NanodeSync
import Synchronization
import Testing

@testable import NanodeClient

// One test (or more) per finding of docs/reports/ios-phase-a-b-review.md.
// "Frozen" windows let real time pass with the test clock stopped: anything
// that retries without waiting on the clock shows up there as a burst.

extension Harness {
    func requests(_ suffix: String, method: String = "GET") -> Int {
        server.httpTransport.requests.filter { $0.httpMethod == method && ($0.url?.path.hasSuffix(suffix) ?? false) }.count
    }

    /// Move the clock `steps` times by `step`, letting the engine run between.
    func tick(_ steps: Int, by step: Duration = .seconds(16)) async {
        for _ in 0..<steps {
            clock.advance(by: step)
            await settle(40)
        }
    }

    func sentIDs(_ connection: FakeConnection) -> [String] {
        connection.sentMessages.compactMap { m -> String? in
            if case .send(let s) = m { return s.clientMsgID }
            return nil
        }
    }
}

@Suite struct EngineReviewTests {
    // MARK: 1

    /// Finding 1: a resync whose page fails waits before subscribing again.
    @Test func aFailingResyncDoesNotLoop() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 10)
        try h.storeFirst(2, of: tid)
        h.server.update {
            $0.resyncThreshold = 3
            $0.eventsFailure = 500
        }
        let (engine, _) = h.engine()
        await engine.open(tid)
        await engine.start()
        try await h.waitLive(engine)
        await settle(300)
        #expect(h.server.subscribes(tid).count <= 2)
        #expect(h.requests("/events") <= 2)
        await h.tick(5)
        #expect(h.server.subscribes(tid).count <= 7)
        #expect(h.requests("/events") <= 7)
        // Once the route works, it catches up.
        h.server.update { $0.eventsFailure = nil }
        await h.tick(2)
        try await eventually("caught up") { await engine.snapshot(threadID: tid)?.phase == .live }
        #expect(try h.storedSeqs(tid) == Array(1...10))
        await engine.stop()
    }

    /// Finding 1, the other "try again" paths: a broken subscription (gaps,
    /// `rate_limited`), a message the server keeps refusing for now, a
    /// thread list that fails. With the clock stopped nothing repeats; with
    /// it moving, each repeats at most once per backoff.
    @Test func nothingRetriesWithoutWaiting() async throws {
        let h = try await Harness()
        let limited = h.server.addThread(events: 2)
        let gappy = h.server.addThread(events: 2)
        let target = h.server.addThread(events: 1)
        h.server.update {
            $0.subscribeErrors[limited] = "rate_limited"
            $0.gapOnReplay = [gappy]
            $0.sendFailure = (503, "unavailable")
            $0.listFailure = 500
        }
        let (engine, _) = h.engine()
        await engine.open(limited)
        await engine.open(gappy)
        _ = await engine.send(threadID: target, text: "x")
        await engine.start()
        try await h.waitLive(engine)
        await settle(300)
        #expect(h.server.subscribes(limited).count == 1)
        #expect(h.server.subscribes(gappy).count <= 2)
        #expect(h.server.sent("send").count == 1)
        #expect(h.requests("/v1/threads") == 1)
        let window = 5
        await h.tick(window)
        #expect(h.server.subscribes(limited).count <= 1 + window)
        #expect(h.server.subscribes(gappy).count <= 2 + window)
        #expect(h.server.sent("send").count <= 1 + window)
        #expect(h.requests("/v1/threads") == 1)
        #expect(h.server.transport.connections.count == 1)
        // Everything the engine sent and asked in all: bounded.
        #expect(h.server.trace.count < 80)
        await engine.stop()
    }

    // MARK: 2

    /// Finding 2: one unacknowledged message per thread, so a transient error
    /// on A cannot let B go first.
    @Test func aTransientErrorKeepsTheOrder() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        let (engine, _) = h.engine()
        let a = await engine.send(threadID: tid, text: "A")
        let b = await engine.send(threadID: tid, text: "B")
        h.server.update { _ = $0.failSendOnce.insert(a) }
        await engine.start()
        try await h.waitLive(engine)
        try await eventually("A refused once") { h.server.sent("send").count == 1 }
        await settle(100)
        let first = try #require(h.server.transport.connections.first)
        #expect(h.sentIDs(first) == [a])
        await h.tick(2)
        try await eventually("both acked") { try h.store.outboxRows().isEmpty }
        #expect(h.sentIDs(first) == [a, a, b])
        #expect(h.server.acceptedOrder == [a, b])
        await engine.stop()
    }

    // MARK: 3

    /// Finding 3: a refresh during a refresh waits for it, and a thread that
    /// arrived meanwhile (with an unsent message) is kept.
    @Test func overlappingRefreshesKeepANewThread() async throws {
        let h = try await Harness()
        _ = h.server.addThread(title: "old", events: 1)
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        h.server.update {
            $0.holdLists = true
            $0.ackSends = false
        }
        let first = Task { await engine.refreshThreads() }
        try await eventually("first list out") { h.server.listGate.waiting == 1 }
        let fresh = h.server.addThread(title: "new", events: 1)
        try await eventually("patched in") { await engine.currentThreads().contains { $0.id == fresh } }
        _ = await engine.send(threadID: fresh, text: "keep me")
        let second = Task { await engine.refreshThreads() }
        await settle(100)
        #expect(h.requests("/v1/threads") == 2)  // the opening's, and one more
        h.server.releaseLists()
        await first.value
        await second.value
        #expect(await engine.currentThreads().contains { $0.id == fresh })
        #expect(try h.store.outboxRows().map(\.threadID) == [fresh])
        await engine.stop()
    }

    /// Finding 3: a list that leaves a thread out removes the thread but
    /// not its unsent messages.
    @Test func aListNeverDeletesOutboxRows() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        h.server.update { $0.ackSends = false }
        let id = await engine.send(threadID: tid, text: "x")
        try await eventually("sent") { h.server.sent("send").count == 1 }
        h.server.update { $0.threads[tid] = nil }
        await engine.refreshThreads()
        #expect(await engine.currentThreads().isEmpty)
        #expect(try h.store.outboxRows().map(\.clientMsgID) == [id])
        await engine.stop()
    }

    // MARK: 5

    /// Finding 5: a socket the server (or the network) closed is closed by
    /// the engine too, releasing its URLSession.
    @Test func aSocketClosedByTheServerIsReleased() async throws {
        let h = try await Harness()
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        h.server.dropSockets()
        try await h.reconnect(engine)
        try await h.waitLive(engine)
        #expect(h.server.transport.connections.first?.closedByClient != nil)
        await engine.stop()
    }

    // MARK: 6 and 9

    /// Finding 6: a message refused 401 twice (after a refresh) ends the
    /// session; the row stays, unsent, and is not retried.
    @Test func a401AfterARefreshEndsTheSessionAndKeepsTheRow() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        h.server.update {
            $0.socketsRefused = true
            $0.always401Suffixes = ["/messages"]
        }
        let (engine, updates) = h.engine()
        await engine.start()
        let id = await engine.send(threadID: tid, text: "x")
        try await eventually("ended") { updates.ended == .signInAgain }
        await h.tick(4)
        #expect(h.requests("/messages", method: "POST") == 2)
        #expect(try h.store.outboxRows().map(\.clientMsgID) == [id])
        #expect(try h.store.outboxRows().first?.isFailed == false)
    }

    /// Finding 9: a Keychain that refuses the refreshed session does not fail
    /// the message for good; it goes once the Keychain works.
    @Test func aKeychainFailureDoesNotFailTheMessage() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        h.server.update { $0.socketsRefused = true }
        let (engine, _) = h.engine()
        await engine.start()
        try await eventually("waiting") {
            if case .waiting = await engine.connectionState { return true }
            return false
        }
        h.keychain.failWrites = true
        h.clock.advance(by: .seconds(3600))
        await settle()
        let id = await engine.send(threadID: tid, text: "x")
        await settle(100)
        #expect(try h.store.outboxRows().map(\.clientMsgID) == [id])
        #expect(try h.store.outboxRows().first?.isFailed == false)
        h.keychain.failWrites = false
        await h.tick(3)
        try await eventually("sent") { try h.store.outboxRows().isEmpty }
        #expect(h.server.messageCount == 1)
        await engine.stop()
    }

    // MARK: 7

    /// Finding 7: no answer from `GET /v1/me` after a 4403 asks again, then
    /// ends the session as signed out (which wipes the cache).
    @Test func a4403WithNoAnswerFromMeEndsAsSignedOut() async throws {
        let h = try await Harness()
        h.server.update {
            $0.closeOnConnect = [4403]
            $0.meNetworkFailures = 10
        }
        let (engine, updates) = h.engine()
        await engine.start()
        try await eventually("asked") { h.requests("/v1/me") == 1 }
        await h.tick(3)
        try await eventually("ended") { updates.ended != nil }
        #expect(updates.ended == .signedOut)
        #expect(h.requests("/v1/me") == 3)
    }

    @Test func a4403AnsweredAfterARetryDecides() async throws {
        let h = try await Harness()
        h.server.update {
            $0.closeOnConnect = [4403]
            $0.meNetworkFailures = 1
            $0.meError = (409, "account_deleting")
        }
        let (engine, updates) = h.engine()
        await engine.start()
        try await eventually("asked") { h.requests("/v1/me") == 1 }
        await h.tick(1)
        try await eventually("ended") { updates.ended != nil }
        #expect(updates.ended == .accountDeleting)
    }

    /// Finding 7: `/v1/me` answering 200 contradicts the 4403: reconnect once;
    /// a second 4403 ends the session as not allowed.
    @Test func a4403ContradictedByMeReconnectsOnce() async throws {
        let h = try await Harness()
        h.server.update { $0.closeOnConnect = [4403, 4403] }
        let (engine, updates) = h.engine()
        await engine.start()
        try await eventually("asked") { h.requests("/v1/me") == 1 }
        try await h.reconnect(engine)
        try await eventually("ended") { updates.ended != nil }
        #expect(updates.ended == .notAllowed)
        #expect(h.server.transport.connections.count == 2)
        #expect(h.requests("/v1/me") == 1)
    }

    // MARK: 8

    /// Finding 8: a mark-read that fails is sent again.
    @Test func aFailedMarkReadIsSentAgain() async throws {
        let h = try await Harness()
        let tid = h.server.addThread(events: 9)
        h.server.update { $0.readFailures = 4 }
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        @Sendable func reads() -> [Int64] {
            h.server.httpTransport.requests.filter { $0.url?.path.hasSuffix("/read") == true }
                .compactMap { $0.httpBody.flatMap { try? NanodeJSON.decode(MarkReadRequest.self, from: $0) }?.seq }
        }
        await engine.markRead(threadID: tid, seq: 5)
        try await eventually("first") { reads() == [5] }
        await h.tick(3)
        // Three tries, then it waits for the next call.
        #expect(reads() == [5, 5, 5])
        await engine.markRead(threadID: tid, seq: 5)
        try await eventually("fourth") { reads().count == 4 }
        await h.tick(1)
        try await eventually("fifth succeeds") { reads() == [5, 5, 5, 5, 5] }
        await engine.markRead(threadID: tid, seq: 5)
        await settle()
        #expect(reads().count == 5)
        await engine.stop()
    }

    // MARK: 10

    /// Finding 10: a connection that reached `ready` resets the backoff, also
    /// when the silence watchdog ended it.
    @Test func theWatchdogStillResetsTheBackoff() async throws {
        let h = try await Harness()
        h.server.update {
            $0.socketsRefused = true
            $0.answerPings = false
        }
        let (engine, _) = h.engine()
        await engine.start()
        for _ in 0..<3 { try await h.reconnect(engine) }
        h.server.update { $0.socketsRefused = false }
        try await h.reconnect(engine)
        try await h.waitLive(engine)
        try await eventually("watchdog armed") { h.clock.deadlines.contains(.seconds(45)) }
        h.clock.advance(by: .seconds(45))
        try await eventually("lost") {
            if case .waiting(let attempt, let delay) = await engine.connectionState {
                return attempt == 1 && delay <= .milliseconds(500)
            }
            return false
        }
        await engine.stop()
    }

    /// Finding 10: frames are read while the thread list loads, so a slow
    /// list cannot make the watchdog drop a healthy socket.
    @Test func aSlowListDoesNotStarveTheWatchdog() async throws {
        let h = try await Harness()
        h.server.update { $0.holdLists = true }
        let (engine, _) = h.engine()
        await engine.start()
        try await eventually("list out") { h.server.listGate.waiting == 1 }
        try await eventually("timers armed") { h.clock.deadlines.contains(.seconds(45)) }
        for _ in 0..<3 {
            h.clock.advance(by: .seconds(20))
            try await eventually("pong read") { h.server.trace.filter { $0 == "ws> ping" }.count >= 1 }
            await settle(40)
        }
        #expect(h.server.transport.connections.count == 1)
        #expect(await engine.connectionState == .connecting)
        h.server.releaseLists()
        try await h.waitLive(engine)
        #expect(h.server.transport.connections.count == 1)
        await engine.stop()
    }

    // MARK: 11

    /// Finding 11: a second `thread_id_taken` fails the creation for good.
    @Test func aSecondTakenIDIsPermanent() async throws {
        let h = try await Harness()
        h.server.update { $0.takeAll = true }
        let (engine, _) = h.engine()
        _ = await engine.createThread(title: "x", message: "hi")
        await engine.start()
        try await eventually("failed") { try h.store.outboxRows().first?.isFailed == true }
        await h.tick(4)
        #expect(h.requests("/v1/threads", method: "POST") == 2)
        let row = try #require(try h.store.outboxRows().first)
        #expect(row.state == .failed(code: .threadIDTaken, message: "m"))
        await engine.stop()
    }

    /// Found while fixing: 4401 right after `ready`, again and again, must
    /// not reconnect-and-refresh in a loop (the count resets only for a
    /// socket that lived), so it ends after three like any 4401s in a row.
    @Test func a4401AfterReadyDoesNotLoop() async throws {
        let h = try await Harness()
        h.server.update { $0.closeAfterReady = Array(repeating: 4401, count: 50) }
        let (engine, updates) = h.engine()
        await engine.start()
        try await eventually("ended") { updates.ended != nil }
        #expect(updates.ended == .signInAgain)
        #expect(h.server.transport.connections.count == 3)
        #expect(h.server.refreshCount == 2)
    }
}
