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
        #expect(handle.channel == 1)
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
        if case .failure(let e as APIError) = result { #expect(e.code == .unavailable) } else { Issue.record("not unavailable") }
        #expect(h.server.sent("term.open").count == 1)
        // The server's answer after all: detached, not held.
        let open = try #require(h.server.state.withLock { $0.termOpens.first })
        h.server.current?.push(
            .termAttached(TermAttached(reqID: open.reqID, threadID: tid, terminalID: "u1", channel: 1, cols: 80, rows: 24)))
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
        await engine.sendInput(channel: 77, Data("nobody".utf8))
        let frames = try h.server.current!.sentData.map { try TermFrame.decode($0) }
        #expect(frames.map(\.data.count) == [65536, 65536, 22528])
        #expect(frames.allSatisfy { $0.kind == .input && $0.channel == handle.channel })
        #expect(frames.reduce(Data()) { $0 + $1.data } == paste)
        await engine.stop()
    }

    @Test func resizeIsCheckedBeforeSending() async throws {
        let (h, engine, _, tid) = try await live()
        let handle = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        for (cols, rows) in [(1, 24), (501, 24), (80, 0), (80, 201)] {
            await #expect(throws: APIError.self) { try await engine.resizeTerminal(channel: handle.channel, cols: cols, rows: rows) }
        }
        await #expect(throws: APIError.self) { try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 600, rows: 24) }
        try await engine.resizeTerminal(channel: handle.channel, cols: 2, rows: 200)
        try await engine.resizeTerminal(channel: handle.channel, cols: 500, rows: 1)
        #expect(h.server.trace.filter { $0.hasPrefix("ws> term.resize") } == ["ws> term.resize 1 2x200", "ws> term.resize 1 500x1"])
        #expect(h.server.sent("term.open").count == 1)
        await engine.stop()
    }

    @Test func detachEndsTheStreamWhenTheServerCloses() async throws {
        let (h, engine, _, tid) = try await live()
        let handle = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        h.server.current?.pushOutput(handle.channel, "x")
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
        h.server.current?.push(.termClosed(TermClosed(channel: a.channel, exitCode: 3)))
        h.server.current?.push(.termClosed(TermClosed(channel: b.channel)))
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
        h.server.current?.pushOutput(a.channel, "stale")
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
        c.pushOutput(a.channel, "A1")
        c.pushOutput(99, "nobody")
        c.pushOutput(b.channel, "B1")
        c.pushOutput(a.channel, "A2")
        c.pushBinary(TermFrame(kind: .input, channel: a.channel, data: Data("wrong way".utf8)).encode())
        c.pushBinary(Data([2]))
        c.pushOutput(b.channel, "B2")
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
        for _ in 0..<5 { h.server.current?.pushOutput(handle.channel, String(repeating: "x", count: 300)) }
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
        h.server.append(tid, "terminal.opened", ["terminal_id": "u1", "title": "u1", "owner": "user", "cols": 80, "rows": 24])
        try await eventually("opened") {
            updates.all.contains { if case .live(tid, let t, _) = $0 { t.map(\.terminalID) == ["u1"] } else { false } }
        }
        h.server.append(tid, "terminal.closed", ["terminal_id": "u1", "exit_code": 0])
        try await eventually("closed") {
            if case .live(tid, let t, _) = updates.all.last(where: { if case .live = $0 { true } else { false } }) {
                return t.isEmpty
            }
            return false
        }
        #expect(await engine.snapshot(threadID: tid)?.terminals.isEmpty == true)
        await engine.stop()
    }
}
