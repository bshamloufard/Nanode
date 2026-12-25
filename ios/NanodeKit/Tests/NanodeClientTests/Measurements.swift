import Foundation
import NanodeProto
import NanodeSync
import Synchronization
import Testing

@testable import NanodeClient

/// How long the paths take that every thread goes through: reading events,
/// replaying them, streaming a message, opening a long thread.
///
/// They print times and check only that the work was done, since a time
/// depends on the machine. They run when asked for, one at a time; compare
/// two builds on the same quiet Mac:
///
/// ```sh
/// NANODE_MEASURE=1 swift test --package-path ios/NanodeKit --filter Measurements
/// NANODE_MEASURE=1 swift test --package-path ios/NanodeKit --filter Measurements \
///     -c release -Xswiftc -enable-testing --scratch-path ios/NanodeKit/.build/measure
/// ```
///
/// The release figures are the ones to compare; a debug build says what a
/// developer waits for.
@Suite(.serialized, .enabled(if: ProcessInfo.processInfo.environment["NANODE_MEASURE"] != nil))
struct Measurements {
    static let runs = 7
    static let tid = UUIDString.random()

    /// 2,000 `event` frames, read and applied to what the engine and the
    /// screen hold.
    @Test func reading2000Events() throws {
        let frames = Self.frames(Self.events(items: 1000))
        try Self.measure("decode 2,000 events") {
            var read = 0
            for frame in frames {
                guard case .event = try ServerMessage(jsonString: frame) else { continue }
                read += 1
            }
            #expect(read == 2000)
        }
        try Self.measure("decode and reduce 2,000 events") {
            var log = ThreadLog(threadID: Self.tid, afterSeq: 0)
            var timeline = ThreadTimeline()
            for frame in frames {
                guard case .event(let event) = try ServerMessage(jsonString: frame) else { continue }
                _ = log.onEvent(event)
                timeline.apply(event)
            }
            #expect(log.completedItemIDs.count == 1000 && timeline.entries.count == 1000)
        }
    }

    /// The engine replays 2,000 events into a store on disk, from the
    /// `subscribe` to `caught_up`.
    @Test func replaying2000Events() async throws {
        let events = Self.events(items: 1001)
        let replay = Self.frames(Array(events.dropFirst(2)))
        try await Self.measure("replay 2,000 events into a store on disk") { root in
            let store = try Store(url: root.appendingPathComponent("s.sqlite"))
            try store.apply(events: Array(events.prefix(2)), threadID: Self.tid)
            let fixture = try await ScriptedEngine(store: store, tid: Self.tid, lastSeq: 2002, replay: replay)
            let updates = fixture.engine.updates
            await fixture.engine.open(Self.tid)
            let start = ContinuousClock.now
            await fixture.engine.start()
            await Self.first(of: updates) { if case .live = $0 { true } else { false } }
            let time = ContinuousClock.now - start
            #expect(try store.thread(Self.tid)?.lastApplied == 2002)
            await fixture.engine.stop()
            return time
        }
    }

    /// A message grows by 2,000 deltas, in the log and through the engine.
    @Test func streaming2000Deltas() async throws {
        let piece = "a few more words, "
        let deltas = (0..<2000).map { i in
            Delta(threadID: Self.tid, itemID: "it_1", kind: .text, offset: Int64(i * piece.count), text: piece)
        }
        Self.measure("2,000 deltas into the log") {
            var log = ThreadLog(threadID: Self.tid, afterSeq: 0)
            _ = log.onCaughtUp(CaughtUp(threadID: Self.tid, seq: 0))
            for delta in deltas { _ = log.onDelta(delta) }
            #expect(log.held(itemID: "it_1", kind: .text)?.length == Int64(2000 * piece.count))
        }
        let frames = try deltas.map { String(decoding: try NanodeJSON.encode(ServerMessage.delta($0)), as: UTF8.self) }
        let whole = String(repeating: piece, count: 2000)
        try await Self.measure("2,000 deltas through the engine") { root in
            let store = try Store(url: root.appendingPathComponent("s.sqlite"))
            let fixture = try await ScriptedEngine(store: store, tid: Self.tid, lastSeq: 0, replay: [])
            let (opening, streaming) = (fixture.engine.updates, fixture.engine.updates)
            await fixture.engine.open(Self.tid)
            await fixture.engine.start()
            await Self.first(of: opening) { if case .live = $0 { true } else { false } }
            let start = ContinuousClock.now
            for frame in frames { fixture.connection?.pushRaw(frame) }
            await Self.first(of: streaming) {
                if case .streaming(_, let held) = $0 { held.text == whole } else { false }
            }
            let time = ContinuousClock.now - start
            await fixture.engine.stop()
            return time
        }
    }

    /// A thread of 3,000 items opens from the store: until the engine has
    /// told the screen, and then until the screen has its rows.
    @Test func opening3000Items() async throws {
        let events = Self.events(items: 3000)
        let root = try Self.directory()
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try Store(url: root.appendingPathComponent("s.sqlite"))
        try store.apply(events: events, threadID: Self.tid)
        let fixture = try await ScriptedEngine(store: store, tid: Self.tid, lastSeq: 6000, replay: [])
        var opened: ThreadSnapshot?
        try await Self.measure("open a 3,000-item thread: the engine") { _ in
            await fixture.engine.close(Self.tid)
            let start = ContinuousClock.now
            await fixture.engine.open(Self.tid)
            opened = await fixture.engine.snapshot(threadID: Self.tid)
            return ContinuousClock.now - start
        }
        let snapshot = try #require(opened)
        #expect(snapshot.events.count == EngineOptions().openEventsLimit)
        Self.measure("open a 3,000-item thread: the rows") {
            #expect(ThreadTimeline(events: snapshot.events).entries.count == snapshot.events.count / 2)
        }
    }

    // MARK: - What is measured

    /// `items` steps as an agent takes them, each started and completed:
    /// mostly tool calls with a page of output, some messages.
    static func events(items: Int) -> [Event] {
        let turn = UUIDString.random()
        let output = String(repeating: "Compiling nanode-proto v0.1.0 (/work/crates/nanode-proto)\n", count: 20)
        let prose = String(repeating: "The queue was wrong: it let a later write go first. ", count: 12)
        return (0..<items).flatMap { i -> [Event] in
            var item: [String: JSONValue] = ["id": .string("it_\(i)")]
            var done = item
            if i % 4 == 0 {
                item.merge(["kind": "agent_message", "title": "Message", "text": ""]) { $1 }
                done.merge(["kind": "agent_message", "title": "Message", "text": .string(prose)]) { $1 }
            } else {
                let call: [String: JSONValue] = [
                    "kind": "tool_call", "title": "cargo test", "tool": "bash", "channel": "shell",
                    "input": [
                        "command": .string("cargo test -p nanode-proto case_\(i)"), "timeout": 120, "tty": false,
                    ],
                ]
                item.merge(call) { $1 }
                item["status"] = "running"
                done.merge(call) { $1 }
                done.merge([
                    "status": "ok", "exit_code": 0, "duration_ms": .int(Int64(i)),
                    "output": [
                        "text": .string(output), "truncated": false, "total_bytes": .int(Int64(output.utf8.count)),
                    ],
                ]) { $1 }
            }
            let seq = Int64(2 * i + 1)
            return [
                Event(
                    threadID: tid, seq: seq, ts: t0, type: "item.started", turnID: turn, data: ["item": .object(item)]),
                Event(
                    threadID: tid, seq: seq + 1, ts: t0, type: "item.completed", turnID: turn,
                    data: ["item": .object(done)]),
            ]
        }
    }

    static func frames(_ events: [Event]) -> [String] {
        events.compactMap { try? NanodeJSON.encode(ServerMessage.event($0)) }.map {
            String(decoding: $0, as: UTF8.self)
        }
    }

    // MARK: - Measuring

    /// Read `updates` up to the first that `matches`.
    static func first(of updates: AsyncStream<EngineUpdate>, _ matches: (EngineUpdate) -> Bool) async {
        for await update in updates where matches(update) { return }
    }

    static func directory() throws -> URL {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("nanode-measure-\(UUID())")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        return root
    }

    static func measure(_ what: String, _ body: () throws -> Void) rethrows {
        let clock = ContinuousClock()
        report(what, try (0..<runs).map { _ in try clock.measure(body) })
    }

    /// `body` times its own part, in a directory of its own.
    static func measure(_ what: String, _ body: (URL) async throws -> Duration) async throws {
        var times: [Duration] = []
        for _ in 0..<runs {
            let root = try directory()
            defer { try? FileManager.default.removeItem(at: root) }
            times.append(try await body(root))
        }
        report(what, times)
    }

    private static func report(_ what: String, _ times: [Duration]) {
        #if DEBUG
        let build = "debug"
        #else
        let build = "release"
        #endif
        let ms = times.map { $0.seconds * 1000 }.sorted()
        let text = [ms[ms.count / 2], ms[0], ms[ms.count - 1]].map { String(format: "%.1f", $0) }
        print("MEASURED [\(build)] \(what): median \(text[0]) ms (\(text[1]) to \(text[2]))")
    }
}

/// An engine on the real clock whose server answers `subscribe` with frames
/// written beforehand, so that only the client's work is timed.
private struct ScriptedEngine {
    let engine: SyncEngine
    private let transport: FakeSocketTransport
    /// Holds the routes: the transport and HTTP keep only a weak hold.
    private let server: FakeServer

    var connection: FakeConnection? { transport.connections.last }

    init(store: Store, tid: UUIDString, lastSeq: Int64, replay: [String]) async throws {
        let clock = SystemClock()
        let server = FakeServer(clock: clock)
        let thread = NanodeThread(
            id: tid, title: "t", model: "m", state: .active, rev: 1, lastSeq: lastSeq, lastReadSeq: 0,
            lastActivityAt: t0,
            createdAt: t0)
        server.update { $0.threads[tid] = thread }
        let auth = AuthSession(
            config: server.config, keychain: InMemoryKeychain(), http: server.httpTransport, clock: clock)
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        let user = server.userID
        transport = FakeSocketTransport(
            onConnect: { c in
                c.push(.ready(Ready(userID: user, deviceID: "00000000-0000-0000-0000-0000000000d1", serverTime: t0)))
            },
            onSend: { c, text in
                guard case .subscribe? = try? NanodeJSON.decode(ClientMessage.self, from: Data(text.utf8)) else {
                    return
                }
                c.push(.baseline(Baseline(threadID: tid, thread: thread)))
                for frame in replay { c.pushRaw(frame) }
                c.push(.caughtUp(CaughtUp(threadID: tid, seq: lastSeq)))
            })
        engine = SyncEngine(
            config: server.config, auth: auth,
            api: APIClient(config: server.config, auth: auth, http: server.httpTransport, clock: clock), store: store,
            deviceID: "00000000-0000-0000-0000-0000000000d1", socket: transport, clock: clock)
        self.server = server
    }
}
