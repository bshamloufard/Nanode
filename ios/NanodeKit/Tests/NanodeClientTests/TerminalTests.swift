import Foundation
import NanodeProto
import NanodeSync
import Synchronization
import Testing

@testable import NanodeClient

final class ReaderBox: Sendable {
    let state = Mutex((bytes: Data(), end: TerminalEnd?.none))
}

/// Reads a terminal stream in the background.
final class TerminalReader: Sendable {
    private let box = ReaderBox()
    private let task: Task<Void, Never>

    init(_ handle: TerminalHandle) {
        let box = box
        task = Task {
            for await event in handle.output {
                switch event {
                case .output(let d): box.state.withLock { $0.bytes.append(d) }
                case .ended(let e): box.state.withLock { $0.end = e }
                }
            }
        }
    }

    var text: String { String(decoding: box.state.withLock { $0.bytes }, as: UTF8.self) }
    var bytes: Data { box.state.withLock { $0.bytes } }
    var end: TerminalEnd? { box.state.withLock { $0.end } }
}

/// Every event of a stream, read to its end.
func drain(_ handle: TerminalHandle) async -> [TerminalEvent] {
    var out: [TerminalEvent] = []
    for await e in handle.output { out.append(e) }
    return out
}

@Suite struct TerminalTests {
    func live() async throws -> (Harness, SyncEngine, Collector, UUIDString) {
        let h = try await Harness()
        let tid = h.server.addThread(events: 1)
        let (engine, updates) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        return (h, engine, updates, tid)
    }

    @Test func outputArrivesInOrderWithNothingLostBeforeReading() async throws {
        let (h, engine, _, tid) = try await live()
        h.server.update { $0.termScrollback = ["scroll", "back|"] }
        let handle = try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 80, rows: 24)
        #expect(await engine.wireChannel(of: handle.channel) == 1)
        #expect(handle.terminalID == "u1")
        #expect(handle.threadID == tid)
        #expect((handle.cols, handle.rows) == (80, 24))
        // More output before anyone reads.
        h.server.current?.pushOutput(1, "a")
        h.server.current?.pushOutput(1, "b")
        await settle(50)
        let reader = TerminalReader(handle)
        h.server.current?.pushOutput(1, "c")
        try await eventually("all") { reader.text == "scrollback|abc" }
        let open = try #require(h.server.state.withLock { $0.termOpens.first })
        #expect(open.terminalID == nil)
        #expect(isValidOpaqueID(open.reqID))
        await engine.stop()
    }

    @Test(arguments: [
        "terminal_not_found", "terminal_limit", "invalid_request", "thread_not_active", "thread_not_found",
        "unavailable",
    ])
    func refusalsAreTheContractsCodes(code: String) async throws {
        let (h, engine, _, tid) = try await live()
        h.server.update { $0.termOpenError = code }
        let error = await #expect(throws: APIError.self) {
            try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        }
        #expect(error?.code.rawValue == code)
        #expect(h.server.sent("term.open").count == 1)
        await engine.stop()
    }

    @Test func noAnswerIsUnavailableAfterTheTimeoutAndALateAttachIsLetGo() async throws {
        let h = try await Harness {
            $0.pingInterval = .seconds(1000)
            $0.silenceLimit = .seconds(1000)
        }
        let tid = h.server.addThread(events: 1)
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        h.server.update { $0.termOpenSilent = true }
        let opening = Task { try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 80, rows: 24) }
        try await eventually("timer") { h.clock.deadlines.contains(.seconds(95)) }
        h.clock.advance(by: .seconds(94))
        await settle()
        h.clock.advance(by: .seconds(1))
        let result = await opening.result
        #expect((try? result.get()) == nil)
        if case .failure(let e as APIError) = result {
            #expect(e.code == .unavailable)
        } else {
            Issue.record("not unavailable")
        }
        #expect(h.server.sent("term.open").count == 1)
        // The server's answer after all: detached, not held.
        let open = try #require(h.server.state.withLock { $0.termOpens.first })
        h.server.current?.push(
            .termAttached(
                TermAttached(reqID: open.reqID, threadID: tid, terminalID: "u1", channel: 1, cols: 80, rows: 24)))
        try await eventually("let go") { h.server.sent("term.detach").count == 1 }
        await engine.stop()
    }

    @Test func notConnectedFailsAtOnceAndSendsNothing() async throws {
        let h = try await Harness()
        let (engine, _) = h.engine()
        let error = await #expect(throws: APIError.self) {
            try await engine.openTerminal(threadID: .random(), terminalID: nil, cols: 80, rows: 24)
        }
        #expect(error?.code == .clientNotConnected)
        #expect(h.server.transport.connections.isEmpty)
    }

    @Test func inputIsSplitAt64KiB() async throws {
        let (h, engine, _, tid) = try await live()
        let handle = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        let paste = Data((0..<(150 * 1024)).map { UInt8($0 % 251) })
        await engine.sendInput(channel: handle.channel, paste)
        await engine.sendInput(channel: TerminalChannel(id: 9999), Data("nobody".utf8))
        let frames = try h.server.current!.sentData.map { try TermFrame.decode($0) }
        #expect(frames.map(\.data.count) == [65536, 65536, 22528])
        #expect(frames.allSatisfy { $0.kind == .input && $0.channel == 1 })
        #expect(frames.reduce(Data()) { $0 + $1.data } == paste)
        await engine.stop()
    }

    @Test func resizeIsCheckedBeforeSending() async throws {
        let (h, engine, _, tid) = try await live()
        let handle = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        for (cols, rows) in [(1, 24), (501, 24), (80, 0), (80, 201)] {
            await #expect(throws: APIError.self) {
                try await engine.resizeTerminal(channel: handle.channel, cols: cols, rows: rows)
            }
        }
        await #expect(throws: APIError.self) {
            try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 600, rows: 24)
        }
        try await engine.resizeTerminal(channel: handle.channel, cols: 2, rows: 200)
        try await engine.resizeTerminal(channel: handle.channel, cols: 500, rows: 1)
        #expect(
            h.server.trace.filter { $0.hasPrefix("ws> term.resize") } == [
                "ws> term.resize 1 2x200", "ws> term.resize 1 500x1",
            ])
        #expect(h.server.sent("term.open").count == 1)
        await engine.stop()
    }

    @Test func detachEndsTheStreamWhenTheServerCloses() async throws {
        let (h, engine, _, tid) = try await live()
        let handle = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        h.server.current?.pushOutput(1, "x")
        await engine.detachTerminal(channel: handle.channel)
        #expect(await drain(handle) == [.output(Data("x".utf8)), .ended(.detached)])
        #expect(h.server.sent("term.detach").count == 1)
        // Not held any more: input goes nowhere.
        await engine.sendInput(channel: handle.channel, Data("y".utf8))
        #expect(h.server.current?.sentData.isEmpty == true)
        await engine.stop()
    }

    @Test func termClosedEndsWithOrWithoutAnExitCode() async throws {
        let (h, engine, _, tid) = try await live()
        let a = try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 80, rows: 24)
        let b = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        h.server.current?.push(.termClosed(TermClosed(channel: 1, exitCode: 3)))
        h.server.current?.push(.termClosed(TermClosed(channel: 2)))
        #expect(await drain(a) == [.ended(.exited(code: 3))])
        #expect(await drain(b) == [.ended(.detached)])
        await engine.stop()
    }

    @Test func aSocketDropEndsEveryStreamAndNothingReattaches() async throws {
        let (h, engine, _, tid) = try await live()
        let a = try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 80, rows: 24)
        let b = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        h.server.dropSockets()
        #expect(await drain(a) == [.ended(.connectionLost)])
        #expect(await drain(b) == [.ended(.connectionLost)])
        try await h.reconnect(engine)
        try await h.waitLive(engine)
        await settle(100)
        #expect(h.server.sent("term.open").count == 2)
        #expect(h.server.transport.connections[1].sentMessages.allSatisfy { !$0.op.hasPrefix("term.") })
        // A channel number from the old socket is not held on the new one.
        h.server.current?.pushOutput(1, "stale")
        await engine.sendInput(channel: a.channel, Data("x".utf8))
        #expect(h.server.current?.sentData.isEmpty == true)
        await engine.stop()
    }

    @Test func stopEndsEveryStream() async throws {
        let (h, engine, _, tid) = try await live()
        let a = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        await engine.stop()
        #expect(await drain(a) == [.ended(.connectionLost)])
        _ = h  // the fake server lives as long as the test
    }

    @Test func framesGoToTheirChannelOnlyAndUnknownOnesAreDropped() async throws {
        let (h, engine, _, tid) = try await live()
        let a = try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 80, rows: 24)
        let b = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        let ra = TerminalReader(a)
        let rb = TerminalReader(b)
        let c = try #require(h.server.current)
        c.pushOutput(1, "A1")
        c.pushOutput(99, "nobody")
        c.pushOutput(2, "B1")
        c.pushOutput(1, "A2")
        c.pushBinary(TermFrame(kind: .input, channel: 1, data: Data("wrong way".utf8)).encode())
        c.pushBinary(Data([2]))
        c.pushOutput(2, "B2")
        try await eventually("both") { ra.text == "A1A2" && rb.text == "B1B2" }
        await settle(50)
        #expect(ra.text == "A1A2")
        #expect(rb.text == "B1B2")
        await engine.stop()
    }

    @Test func aReaderTooFarBehindIsDetached() async throws {
        let h = try await Harness { $0.terminalBufferLimit = 1000 }
        let tid = h.server.addThread(events: 1)
        let (engine, _) = h.engine()
        await engine.start()
        try await h.waitLive(engine)
        let handle = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        for _ in 0..<5 { h.server.current?.pushOutput(1, String(repeating: "x", count: 300)) }
        try await eventually("detached") { h.server.sent("term.detach").count == 1 }
        let events = await drain(handle)
        #expect(events.last == .ended(.connectionLost))
        let bytes = events.reduce(0) { n, e in if case .output(let d) = e { n + d.count } else { n } }
        #expect(bytes == 900)
        await engine.stop()
    }

    @Test func theTerminalListFollowsCaughtUpAndEvents() async throws {
        let (h, engine, updates, tid) = try await live()
        await engine.open(tid)
        try await eventually("caught up") { await engine.snapshot(threadID: tid)?.phase == .live }
        h.server.append(
            tid, "terminal.opened", ["terminal_id": "u1", "title": "u1", "owner": "user", "cols": 80, "rows": 24])
        try await eventually("opened") {
            updates.all.contains {
                if case .live(tid, let t, _, _) = $0 { t.map(\.terminalID) == ["u1"] } else { false }
            }
        }
        h.server.append(tid, "terminal.closed", ["terminal_id": "u1", "exit_code": 0])
        try await eventually("closed") {
            if case .live(tid, let t, _, _) = updates.all.last(where: { if case .live = $0 { true } else { false } }) {
                return t.isEmpty
            }
            return false
        }
        #expect(await engine.snapshot(threadID: tid)?.terminals.isEmpty == true)
        await engine.stop()
    }

    // MARK: - Background tasks

    /// The last task list the engine sent for `tid`.
    private func lastTasks(_ updates: Collector, _ tid: UUIDString) -> [BackgroundTask]? {
        for update in updates.all.reversed() {
            if case .live(tid, _, _, let tasks) = update { return tasks }
        }
        return nil
    }

    @Test func theTaskListFollowsCaughtUpEventsAndTheRoutes() async throws {
        let (h, engine, updates, tid) = try await live()
        h.server.startTask(tid, "early", output: "built\n")
        await engine.open(tid)
        try await h.waitLive(engine, tid)
        #expect(await engine.snapshot(threadID: tid)?.tasks.map(\.id) == ["early"])
        try await eventually("seeded") { self.lastTasks(updates, tid)?.first?.info.outputBytes == 6 }

        h.server.startTask(tid, "dev", notify: false, itemID: "toolu_dev", output: String(repeating: "x", count: 100))
        try await eventually("started") { self.lastTasks(updates, tid)?.map(\.id) == ["early", "dev"] }
        #expect(lastTasks(updates, tid)?.last?.itemID == "toolu_dev")
        h.server.endTask(tid, "early", .exited, exitCode: 1)
        try await eventually("ended") { self.lastTasks(updates, tid)?.first?.info.state == .exited }

        // Output: the tail first, then from where it left off.
        let tail = try await engine.taskOutput(threadID: tid, taskID: "dev", limit: 10)
        #expect(tail.offset == 90 && tail.nextOffset == 100 && tail.text == String(repeating: "x", count: 10))
        h.server.update { $0.taskOutputs["dev"]! += "ready\n" }
        let next = try await engine.taskOutput(threadID: tid, taskID: "dev", offset: tail.nextOffset)
        #expect(next.text == "ready\n" && next.nextOffset == 106)

        // A fresh list brings what only the machine knows, and keeps the item.
        h.server.update { $0.tasks[tid]![1].outputBytes = 106 }
        let fresh = try await engine.refreshTasks(tid)
        #expect(
            fresh.map(\.id) == ["early", "dev"] && fresh[1].info.outputBytes == 106 && fresh[1].itemID == "toolu_dev")
        try await eventually("sent") { self.lastTasks(updates, tid) == fresh }

        // Stopped by the user: the answer at once, then the event's facts.
        let stopped = try await engine.stopTask(threadID: tid, taskID: "dev")
        #expect(stopped.info.state == .stopped)
        try await eventually("who stopped it") { self.lastTasks(updates, tid)?.last?.stoppedBy == .user }
        #expect(await engine.snapshot(threadID: tid)?.tasks.last?.durationMs != nil)
        // Safe to repeat.
        #expect(try await engine.stopTask(threadID: tid, taskID: "dev").info.state == .stopped)
        await engine.stop()
    }

    @Test func theTaskRoutesRefuseWithTheirCodes() async throws {
        let (h, engine, _, tid) = try await live()
        await engine.open(tid)
        try await h.waitLive(engine, tid)
        let missing = await #expect(throws: APIError.self) { try await engine.stopTask(threadID: tid, taskID: "nope") }
        #expect(missing?.code == .notFound)
        h.server.update { $0.tasksUnavailable = true }
        let down = await #expect(throws: APIError.self) { try await engine.refreshTasks(tid) }
        #expect(down?.code == .unavailable)
        h.server.update {
            $0.tasksUnavailable = false
            $0.threads[tid]!.state = .warm
        }
        let asleep = await #expect(throws: APIError.self) { try await engine.taskOutput(threadID: tid, taskID: "x") }
        #expect(asleep?.code == .threadNotActive)
        await engine.stop()
    }

    @Test func eventsDuringARefreshApplyOnTopOfItsAnswer() async throws {
        let (h, engine, updates, tid) = try await live()
        await engine.open(tid)
        try await h.waitLive(engine, tid)
        h.server.update { $0.holdTaskLists = true }
        let refresh = Task { try await engine.refreshTasks(tid) }
        try await eventually("list read") { h.server.taskListGate.waiting == 1 }
        // The answer was read before this task started.
        h.server.startTask(tid, "late", itemID: "toolu_late")
        try await eventually("started") { self.lastTasks(updates, tid)?.map(\.id) == ["late"] }
        h.server.taskListGate.push(0)
        let list = try await refresh.value
        #expect(list.map(\.id) == ["late"] && list[0].itemID == "toolu_late")
        await engine.stop()
    }

    // MARK: - Review follow-ups

    /// T1: after a reconnect the wire's channel 1 is another terminal; the
    /// old handle reaches nothing, the new one reaches wire 1.
    @Test func anOldHandleCannotReachANewTerminal() async throws {
        let (h, engine, _, tid) = try await live()
        let old = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        #expect(await engine.wireChannel(of: old.channel) == 1)
        h.server.dropSockets()
        #expect(await drain(old) == [.ended(.connectionLost)])
        try await h.reconnect(engine)
        try await h.waitLive(engine)
        let fresh = try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 80, rows: 24)
        #expect(await engine.wireChannel(of: fresh.channel) == 1)
        #expect(fresh.channel != old.channel)
        await engine.sendInput(channel: old.channel, Data("old".utf8))
        try await engine.resizeTerminal(channel: old.channel, cols: 90, rows: 30)
        await engine.detachTerminal(channel: old.channel)
        let socket = try #require(h.server.current)
        #expect(socket.sentData.isEmpty)
        #expect(!socket.sentMessages.contains { $0.op == "term.resize" || $0.op == "term.detach" })
        await engine.sendInput(channel: fresh.channel, Data("new".utf8))
        let frames = try socket.sentData.map { try TermFrame.decode($0) }
        #expect(frames == [TermFrame(kind: .input, channel: 1, data: Data("new".utf8))])
        await engine.stop()
    }

    /// T2: an open given up (task cancelled) returns at once; the attach that
    /// comes after is let go.
    @Test func aCancelledOpenReturnsAtOnce() async throws {
        let (h, engine, _, tid) = try await live()
        h.server.update { $0.termOpenSilent = true }
        let done = Mutex<(any Error)?>(nil)
        let opening = Task {
            do {
                _ = try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 80, rows: 24)
            } catch {
                done.withLock { $0 = error }
            }
        }
        try await eventually("sent") { h.server.sent("term.open").count == 1 }
        opening.cancel()
        try await eventually("returned", timeout: .seconds(2)) { done.withLock { $0 } != nil }
        #expect(done.withLock { $0 } is CancellationError)
        let open = try #require(h.server.state.withLock { $0.termOpens.first })
        h.server.current?.push(
            .termAttached(
                TermAttached(reqID: open.reqID, threadID: tid, terminalID: "u1", channel: 1, cols: 80, rows: 24)))
        try await eventually("let go") { h.server.sent("term.detach").count == 1 }
        await engine.stop()
    }

    /// T3: a reader whose task is cancelled detaches its channel.
    @Test func aReaderThatStopsDetaches() async throws {
        let (h, engine, _, tid) = try await live()
        let handle = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        let reader = Task { for await _ in handle.output {} }
        h.server.current?.pushOutput(1, "x")
        await settle(50)
        reader.cancel()
        try await eventually("detached") { h.server.sent("term.detach").count == 1 }
        await engine.sendInput(channel: handle.channel, Data("y".utf8))
        #expect(h.server.current?.sentData.isEmpty == true)
        #expect(await engine.wireChannel(of: handle.channel) == nil)
        await engine.stop()
    }

    /// T3: a handle let go without reading detaches its channel.
    @Test func aDroppedHandleDetaches() async throws {
        let (h, engine, _, tid) = try await live()
        var channel: TerminalChannel?
        do {
            let handle = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
            channel = handle.channel
        }
        try await eventually("detached") { h.server.sent("term.detach").count == 1 }
        #expect(await engine.wireChannel(of: channel!) == nil)
        await engine.stop()
    }

    /// T4: a read from a task already cancelled ends at once.
    @Test func aReadFromACancelledTaskEnds() async throws {
        let buffer = TerminalBuffer(limit: 100)
        let done = Mutex(false)
        let task = Task { () -> TerminalEvent? in
            withUnsafeCurrentTask { $0?.cancel() }
            let e = await buffer.next()
            done.withLock { $0 = true }
            return e
        }
        try await eventually("returned", timeout: .seconds(2)) { done.withLock { $0 } }
        #expect(await task.value == nil)
    }

    /// T4: a second reader gets an end at once; the first keeps its place.
    @Test func aSecondReaderEndsAtOnce() async throws {
        let buffer = TerminalBuffer(limit: 100)
        let first = Task { await buffer.next() }
        await settle(50)
        #expect(await buffer.next() == nil)
        _ = buffer.push(Data("x".utf8))
        #expect(await first.value == .output(Data("x".utf8)))
    }
}
