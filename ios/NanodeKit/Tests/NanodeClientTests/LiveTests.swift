import Foundation
import NanodeProto
import NanodeSync
import Synchronization
import Testing

@testable import NanodeClient

// The opt-in test against a running local stack (scripts/mac-dev-up.sh):
// skipped unless NANODE_URL, SUPABASE_URL and SUPABASE_PUBLISHABLE_KEY are
// set (DEV_EMAIL / DEV_PASSWORD default to the dev user). It uses the real
// URLSession transports and the system clock.

let liveEnvironment = ProcessInfo.processInfo.environment
let liveEnabled = ["NANODE_URL", "SUPABASE_URL", "SUPABASE_PUBLISHABLE_KEY"].allSatisfy {
    !(liveEnvironment[$0] ?? "").isEmpty
}

/// The real socket, with every connection recorded and droppable.
final class RecordingSocket: SocketTransport {
    final class Connection: SocketConnection {
        let inner: any SocketConnection
        private let sentLog = Mutex<[String]>([])
        private let opsLog = Mutex<[String: Int]>([:])
        init(_ inner: any SocketConnection) { self.inner = inner }
        var sent: [ClientMessage] {
            sentLog.withLock { $0 }.compactMap { try? NanodeJSON.decode(ClientMessage.self, from: Data($0.utf8)) }
        }
        var ops: [String: Int] { opsLog.withLock { $0 } }
        func receive() async throws -> SocketFrame {
            let frame = try await inner.receive()
            if case .text(let t) = frame, let m = try? ServerMessage(jsonString: t) {
                opsLog.withLock { $0[m.op, default: 0] += 1 }
            }
            return frame
        }
        func send(text: String) {
            sentLog.withLock { $0.append(text) }
            inner.send(text: text)
        }
        func send(data: Data) { inner.send(data: data) }
        func close(code: Int) { inner.close(code: code) }
    }

    private let inner = URLSessionSocketTransport()
    private let all = Mutex<[Connection]>([])
    var connections: [Connection] { all.withLock { $0 } }

    func connect(url: URL, headers: [String: String]) async throws -> any SocketConnection {
        let c = Connection(try await inner.connect(url: url, headers: headers))
        all.withLock { $0.append(c) }
        return c
    }

    /// Cancel the newest socket, as a lost connection would.
    func dropNewest() { connections.last?.inner.close(code: 1001) }
}

func liveLog(_ line: String) { print("LIVE: \(line)") }

@Suite(.enabled(if: liveEnabled, "set NANODE_URL, SUPABASE_URL and SUPABASE_PUBLISHABLE_KEY"), .serialized)
struct LiveTests {
    static let script = """
        Count for me, slowly.

        [[nanode-fake-script
        1:
          slow: 150
          chunk: 3
          say: One, two, three, four, five, six, seven, eight, nine, ten, eleven, twelve, thirteen, fourteen.
          bash: for i in $(seq 5); do echo line $i; sleep 1; done
        2:
          say: Done counting.
        ]]
        """

    @Test(.timeLimit(.minutes(5)))
    func aScriptedTurnSurvivesADropMidStream() async throws {
        let env = liveEnvironment
        let config = ServerConfig(
            nanodeURL: URL(string: env["NANODE_URL"]!)!, supabaseURL: URL(string: env["SUPABASE_URL"]!)!,
            publishableKey: env["SUPABASE_PUBLISHABLE_KEY"]!)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("nanode-live-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let socket = RecordingSocket()
        let session = try NanodeSession.make(
            config: config, keychain: InMemoryKeychain(), socket: socket, storeRoot: root)
        let start = ContinuousClock.now
        func at() -> String { String(format: "%.2fs", (ContinuousClock.now - start).seconds) }

        let signedIn = try await session.signIn(
            email: env["DEV_EMAIL"] ?? "dev@example.test", password: env["DEV_PASSWORD"] ?? "pw-dev")
        liveLog("\(at()) signed in as \(signedIn.user.userID)")
        let engine = signedIn.engine
        let updates = Collector(engine.updates)
        await engine.start()
        try await eventually("connected", timeout: .seconds(20)) { await engine.connectionState == .connected }
        liveLog("\(at()) connected")

        let tid = await engine.createThread(
            repo: RepoRef(owner: "acme", name: "web"), title: "iOS NanodeClient live test", message: Self.script)
        await engine.open(tid)
        await engine.setVisibleThread(tid)
        liveLog("\(at()) thread \(tid) queued")
        try await eventually("created", timeout: .seconds(30)) {
            await engine.currentThreads().first { $0.id == tid }?.state != .pendingCreate
        }
        liveLog("\(at()) created: \(await engine.currentThreads().first { $0.id == tid }?.state.rawValue ?? "?")")

        try await eventually("streaming", timeout: .seconds(120)) { !updates.streaming.isEmpty }
        let firstDelta = updates.streaming.first!
        liveLog("\(at()) first streamed text (\(firstDelta.kind)): \(firstDelta.text.prefix(30))")
        try await eventually("a few deltas", timeout: .seconds(30)) { updates.streaming.count >= 3 }

        // The drop, mid-stream.
        socket.dropNewest()
        let dropped = ContinuousClock.now
        liveLog("\(at()) socket cancelled (streaming updates so far: \(updates.streaming.count))")
        try await eventually("noticed", timeout: .seconds(10)) { await engine.connectionState != .connected }
        let positionAtDrop = await engine.snapshot(threadID: tid)?.lastApplied
        try await eventually("reconnected", timeout: .seconds(30)) {
            let state = await engine.connectionState
            let phase = await engine.snapshot(threadID: tid)?.phase
            return socket.connections.count >= 2 && state == .connected && phase == .live
        }
        liveLog(
            "\(at()) reconnected and caught up in \(String(format: "%.2fs", (ContinuousClock.now - dropped).seconds)); position at drop \(positionAtDrop.map(String.init) ?? "none")"
        )
        let resubscribes = socket.connections.dropFirst().flatMap(\.sent).compactMap { m -> Subscribe? in
            if case .subscribe(let s) = m, s.threadID == tid { return s }
            return nil
        }
        #expect(resubscribes.first?.afterSeq == positionAtDrop)
        liveLog("resubscribed with after_seq \(resubscribes.first?.afterSeq.map(String.init) ?? "none")")

        try await eventually("turn.completed", timeout: .seconds(180)) {
            await engine.snapshot(threadID: tid)?.events.contains { $0.type == "turn.completed" } == true
        }
        liveLog("\(at()) turn.completed")
        // Let the trailing events (thread.state and the like) arrive.
        try await Task.sleep(for: .seconds(2))

        let verifyStart = ContinuousClock.now
        let report = try await engine.verify(tid)
        liveLog("\(report) in \(String(format: "%.3fs", (ContinuousClock.now - verifyStart).seconds))")
        #expect(report.ok, "\(report)")
        #expect(report.storedRange?.lowerBound == 1)

        let snapshot = try #require(await engine.snapshot(threadID: tid))
        #expect(snapshot.events.map(\.seq) == Array(1...(snapshot.lastApplied ?? 0)))
        #expect(snapshot.outbox.isEmpty)
        // Each agent message's last streamed text against its final text.
        for event in snapshot.events where event.type == "item.completed" {
            guard case .itemCompleted(let item) = event.body else { continue }
            let final: String
            switch item.detail {
            case .agentMessage(let text), .reasoning(let text): final = text
            case .toolCall(let call): final = call.output?.text ?? ""
            default: continue
            }
            let streamed = updates.streaming.last { $0.itemID == item.id }
            liveLog(
                "item \(item.id) \(item.kind): final \(final.unicodeScalars.count) scalars; last streamed \(streamed.map { "\($0.base)+\($0.text.unicodeScalars.count)" } ?? "none")\(streamed.map { $0.base == 0 && $0.text == final ? " (equal)" : "" } ?? "")"
            )
        }
        #expect(snapshot.streaming.isEmpty, "held text left for completed items: \(snapshot.streaming)")
        let types = Dictionary(grouping: snapshot.events, by: \.type).mapValues(\.count)
        liveLog("events by type: \(types.sorted { $0.key < $1.key })")
        for (i, c) in socket.connections.enumerated() {
            liveLog("socket \(i + 1) received ops: \(c.ops.sorted { $0.key < $1.key })")
        }
        liveLog(
            "dropped frames: \(await engine.droppedFrames); failures: \(updates.all.filter { if case .failure = $0 { true } else { false } })"
        )
        await engine.stop()
    }

    static let awake = """
        Stay awake for a while.

        [[nanode-fake-script
        1:
          bash: sleep 120
        2:
          say: Done.
        ]]
        """

    @Test(.timeLimit(.minutes(5)))
    func terminalsOnALiveThread() async throws {
        let env = liveEnvironment
        let config = ServerConfig(
            nanodeURL: URL(string: env["NANODE_URL"]!)!, supabaseURL: URL(string: env["SUPABASE_URL"]!)!,
            publishableKey: env["SUPABASE_PUBLISHABLE_KEY"]!)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("nanode-live-term-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let socket = RecordingSocket()
        let session = try NanodeSession.make(
            config: config, keychain: InMemoryKeychain(), socket: socket, storeRoot: root)
        let start = ContinuousClock.now
        func at() -> String { String(format: "%.2fs", (ContinuousClock.now - start).seconds) }
        func took(_ since: ContinuousClock.Instant) -> String {
            String(format: "%.2fs", (ContinuousClock.now - since).seconds)
        }
        let signedIn = try await session.signIn(
            email: env["DEV_EMAIL"] ?? "dev@example.test", password: env["DEV_PASSWORD"] ?? "pw-dev")
        let engine = signedIn.engine
        await engine.start()
        try await eventually("connected", timeout: .seconds(20)) { await engine.connectionState == .connected }
        let tid = await engine.createThread(
            repo: RepoRef(owner: "acme", name: "web"), title: "iOS terminal live test", message: Self.awake)
        await engine.open(tid)
        try await eventually("created", timeout: .seconds(30)) {
            await engine.currentThreads().first { $0.id == tid }?.state != .pendingCreate
        }
        let state0 = await engine.currentThreads().first { $0.id == tid }?.state.rawValue ?? "?"
        liveLog("\(at()) thread \(tid) created (\(state0))")

        // The agent's terminal, opened while the thread is still waking.
        var t = ContinuousClock.now
        let agent = try await engine.openTerminal(threadID: tid, terminalID: "agent", cols: 80, rows: 24)
        liveLog("\(at()) term.open agent on a \(state0) thread answered in \(took(t)): channel \(agent.channel)")
        let agentReader = TerminalReader(agent)
        try await eventually("active", timeout: .seconds(60)) {
            await engine.currentThreads().first { $0.id == tid }?.state == .active
        }
        try await eventually("agent output", timeout: .seconds(30)) { !agentReader.bytes.isEmpty }
        liveLog("\(at()) agent terminal output so far: \(agentReader.bytes.count) bytes")

        // A terminal of the user's own, on the active thread.
        t = ContinuousClock.now
        let user = try await engine.openTerminal(threadID: tid, terminalID: nil, cols: 80, rows: 24)
        liveLog(
            "\(at()) term.open (new) on the active thread answered in \(took(t)): \(user.terminalID), channel \(user.channel)"
        )
        let userReader = TerminalReader(user)
        await engine.sendInput(channel: user.channel, Data("echo nanode-term-$((6*7))\n".utf8))
        t = ContinuousClock.now
        try await eventually("echo", timeout: .seconds(30)) { userReader.text.contains("nanode-term-42") }
        liveLog("\(at()) echo answered in \(took(t))")
        try await engine.resizeTerminal(channel: user.channel, cols: 100, rows: 30)
        await engine.sendInput(channel: user.channel, Data("exit\n".utf8))
        try await eventually("exited", timeout: .seconds(30)) { userReader.end != nil }
        #expect(userReader.end == .exited(code: 0))
        liveLog("\(at()) user terminal ended: \(String(describing: userReader.end))")

        // Cut the socket: the agent's channel is lost; attach again by id.
        let before = agentReader.bytes.count
        socket.dropNewest()
        try await eventually("lost", timeout: .seconds(10)) { agentReader.end != nil }
        #expect(agentReader.end == .connectionLost)
        try await eventually("reconnected", timeout: .seconds(30)) {
            let state = await engine.connectionState
            return socket.connections.count >= 2 && state == .connected
        }
        t = ContinuousClock.now
        let again = try await engine.openTerminal(threadID: tid, terminalID: agent.terminalID, cols: 80, rows: 24)
        liveLog("\(at()) reattached agent in \(took(t)): channel \(again.channel) on socket 2")
        let againReader = TerminalReader(again)
        try await eventually("scrollback again", timeout: .seconds(30)) { !againReader.bytes.isEmpty }
        await settle(500)
        liveLog("scrollback: \(before) bytes before the cut, \(againReader.bytes.count) after the reattach")
        // The whole scrollback again (it can only have grown).
        #expect(againReader.bytes.count >= before)
        await engine.detachTerminal(channel: again.channel)
        try await eventually("detached", timeout: .seconds(10)) { againReader.end != nil }
        #expect(againReader.end == .detached)
        liveLog("\(at()) detached: \(String(describing: againReader.end))")
        await engine.stop()
    }
}
