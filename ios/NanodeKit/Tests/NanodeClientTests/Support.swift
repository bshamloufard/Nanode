import Foundation
import NanodeProto
import Synchronization
import Testing

@testable import NanodeClient

// Test seams: a clock driven by hand, an HTTP stub, an async queue, a
// scripted socket, and a helper that waits for a condition.

struct TimedOut: Error, CustomStringConvertible {
    var what: String
    var description: String { "timed out waiting for \(what)" }
}

/// Wait (in real time, polling) until `condition` holds.
func eventually(
    _ what: String, timeout: Duration = .seconds(5), sourceLocation: SourceLocation = #_sourceLocation,
    _ condition: @Sendable () async throws -> Bool
) async throws {
    let start = ContinuousClock.now
    while ContinuousClock.now - start < timeout {
        if try await condition() { return }
        try await Task.sleep(for: .milliseconds(3))
    }
    Issue.record("timed out waiting for \(what)", sourceLocation: sourceLocation)
    throw TimedOut(what: what)
}

/// Let other tasks run for a moment (real time).
func settle(_ ms: Int = 30) async {
    try? await Task.sleep(for: .milliseconds(ms))
}

// MARK: - Clocks

/// A clock that moves only when told. Sleepers wake when ``advance(by:)``
/// passes their deadline.
final class ManualClock: EngineClock {
    private struct Sleeper {
        let id: Int
        let deadline: Duration
        let continuation: CheckedContinuation<Void, any Error>
    }

    private struct State {
        var elapsed: Duration = .zero
        var sleepers: [Sleeper] = []
        var next = 0
        var cancelled: Set<Int> = []
    }

    private let state = Mutex(State())
    let base = Date(timeIntervalSince1970: 1_800_000_000)

    func now() -> Date { base.addingTimeInterval(state.withLock { $0.elapsed }.seconds) }
    func uptime() -> Duration { state.withLock { $0.elapsed } }

    var sleeperCount: Int { state.withLock { $0.sleepers.count } }
    var deadlines: [Duration] { state.withLock { s in s.sleepers.map { $0.deadline - s.elapsed }.sorted() } }

    func sleep(for duration: Duration) async throws {
        if duration <= .zero {
            try Task.checkCancellation()
            await Task.yield()
            return
        }
        let id = state.withLock { s in
            s.next += 1
            return s.next
        }
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (c: CheckedContinuation<Void, any Error>) in
                let cancelled = state.withLock { s in
                    if s.cancelled.remove(id) != nil { return true }
                    s.sleepers.append(Sleeper(id: id, deadline: s.elapsed + duration, continuation: c))
                    return false
                }
                if cancelled { c.resume(throwing: CancellationError()) }
            }
        } onCancel: {
            let c = state.withLock { s -> CheckedContinuation<Void, any Error>? in
                if let i = s.sleepers.firstIndex(where: { $0.id == id }) {
                    return s.sleepers.remove(at: i).continuation
                }
                s.cancelled.insert(id)
                return nil
            }
            c?.resume(throwing: CancellationError())
        }
    }

    func advance(by duration: Duration) {
        let due = state.withLock { s in
            s.elapsed += duration
            let due = s.sleepers.filter { $0.deadline <= s.elapsed }
            s.sleepers.removeAll { $0.deadline <= s.elapsed }
            return due
        }
        for sleeper in due { sleeper.continuation.resume() }
    }
}

/// A clock whose sleeps return at once, recording what was asked.
final class InstantClock: EngineClock {
    private let state = Mutex((elapsed: Duration.zero, sleeps: [Duration]()))
    let base = Date(timeIntervalSince1970: 1_800_000_000)

    func now() -> Date { base.addingTimeInterval(state.withLock { $0.elapsed }.seconds) }
    func uptime() -> Duration { state.withLock { $0.elapsed } }
    var sleeps: [Duration] { state.withLock { $0.sleeps } }

    func sleep(for duration: Duration) async throws {
        try Task.checkCancellation()
        state.withLock {
            $0.sleeps.append(duration)
            $0.elapsed += duration
        }
    }
}

// MARK: - HTTP

/// An `HTTPTransport` answered by a closure; every request is recorded.
final class StubHTTP: HTTPTransport {
    typealias Handler = @Sendable (URLRequest) async throws -> (Int, [String: String], Data)
    private let handler: Handler
    private let log = Mutex<[URLRequest]>([])

    init(_ handler: @escaping Handler) { self.handler = handler }

    var requests: [URLRequest] { log.withLock { $0 } }

    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        log.withLock { $0.append(request) }
        let (status, headers, data) = try await handler(request)
        let response = HTTPURLResponse(
            url: request.url!, statusCode: status, httpVersion: "HTTP/1.1", headerFields: headers)!
        return (data, response)
    }
}

func json(_ value: JSONValue) -> Data { (try? value.jsonData()) ?? Data() }

func encoded(_ value: some Encodable) -> Data { (try? NanodeJSON.encode(value)) ?? Data() }

func errorBody(_ code: String, _ message: String = "m") -> Data {
    json(["error": ["code": .string(code), "message": .string(message)]])
}

// MARK: - Async queue

/// A queue consumers await, first come first served. ``finish(throwing:)``
/// delivers what is buffered first, then throws.
final class AsyncQueue<Element: Sendable>: Sendable {
    private struct State {
        var buffer: [Element] = []
        var waiters: [CheckedContinuation<Element, any Error>] = []
        var failure: (any Error)?
    }

    private let state = Mutex(State())

    func push(_ value: Element) {
        let waiter = state.withLock { s -> CheckedContinuation<Element, any Error>? in
            guard s.failure == nil else { return nil }
            if !s.waiters.isEmpty { return s.waiters.removeFirst() }
            s.buffer.append(value)
            return nil
        }
        waiter?.resume(returning: value)
    }

    func finish(throwing error: any Error) {
        let waiters = state.withLock { s -> [CheckedContinuation<Element, any Error>] in
            guard s.failure == nil else { return [] }
            s.failure = error
            defer { s.waiters.removeAll() }
            return s.waiters
        }
        for w in waiters { w.resume(throwing: error) }
    }

    var isFinished: Bool { state.withLock { $0.failure != nil } }
    var waiting: Int { state.withLock { $0.waiters.count } }

    func pop() async throws -> Element {
        try await withCheckedThrowingContinuation { (c: CheckedContinuation<Element, any Error>) in
            let ready = state.withLock { s -> Result<Element, any Error>? in
                if !s.buffer.isEmpty { return .success(s.buffer.removeFirst()) }
                if let f = s.failure { return .failure(f) }
                s.waiters.append(c)
                return nil
            }
            if let ready { c.resume(with: ready) }
        }
    }
}

// MARK: - Socket

/// One scripted socket: the test (or ``FakeServer``) pushes frames and
/// closes it; what the engine sends is recorded and handed to `onSend`.
final class FakeConnection: SocketConnection {
    let id: Int
    let headers: [String: String]
    private let inbox = AsyncQueue<SocketFrame>()
    private let sentLog = Mutex<[String]>([])
    private let clientClose = Mutex<Int?>(nil)
    let onSend: @Sendable (FakeConnection, String) -> Void

    init(id: Int, headers: [String: String], onSend: @escaping @Sendable (FakeConnection, String) -> Void) {
        self.id = id
        self.headers = headers
        self.onSend = onSend
    }

    var sent: [String] { sentLog.withLock { $0 } }
    var sentMessages: [ClientMessage] {
        sent.compactMap { try? NanodeJSON.decode(ClientMessage.self, from: Data($0.utf8)) }
    }
    var closedByClient: Int? { clientClose.withLock { $0 } }
    var isClosed: Bool { inbox.isFinished }

    func receive() async throws -> SocketFrame { try await inbox.pop() }

    func send(text: String) {
        guard !inbox.isFinished else { return }
        sentLog.withLock { $0.append(text) }
        onSend(self, text)
    }

    func send(data: Data) {
        guard !inbox.isFinished else { return }
        sentDataLog.withLock { $0.append(data) }
    }

    private let sentDataLog = Mutex<[Data]>([])
    /// Binary frames sent, in order.
    var sentData: [Data] { sentDataLog.withLock { $0 } }

    /// A binary frame from the server.
    func pushBinary(_ data: Data) { inbox.push(.binary(data)) }

    /// Terminal output on `channel`.
    func pushOutput(_ channel: UInt16, _ text: String) {
        pushBinary(TermFrame(kind: .output, channel: channel, data: Data(text.utf8)).encode())
    }

    func close(code: Int) {
        clientClose.withLock { $0 = $0 ?? code }
        inbox.finish(throwing: SocketClosed(code: code))
    }

    // Server side.
    func push(_ message: ServerMessage) {
        guard let text = try? String(decoding: NanodeJSON.encode(message), as: UTF8.self) else { return }
        inbox.push(.text(text))
    }

    func pushRaw(_ text: String) { inbox.push(.text(text)) }

    /// Close from the server with `code` (1006: the network went away).
    func serverClose(_ code: Int) { inbox.finish(throwing: SocketClosed(code: code)) }
}

/// Opens ``FakeConnection``s; `onConnect` decides what each does first.
final class FakeSocketTransport: SocketTransport {
    private let all = Mutex<[FakeConnection]>([])
    private let urls = Mutex<[URL]>([])
    let onConnect: @Sendable (FakeConnection) throws -> Void
    let onSend: @Sendable (FakeConnection, String) -> Void

    init(
        onConnect: @escaping @Sendable (FakeConnection) throws -> Void,
        onSend: @escaping @Sendable (FakeConnection, String) -> Void
    ) {
        self.onConnect = onConnect
        self.onSend = onSend
    }

    var connections: [FakeConnection] { all.withLock { $0 } }
    var lastURL: URL? { urls.withLock { $0.last } }

    func connect(url: URL, headers: [String: String]) async throws -> any SocketConnection {
        urls.withLock { $0.append(url) }
        let connection = all.withLock { list in
            let c = FakeConnection(id: list.count + 1, headers: headers, onSend: onSend)
            list.append(c)
            return c
        }
        try onConnect(connection)
        return connection
    }
}

// MARK: - Collecting updates

/// Collects every update of a stream.
final class UpdateBox: Sendable {
    private let items = Mutex<[EngineUpdate]>([])
    func append(_ u: EngineUpdate) { items.withLock { $0.append(u) } }
    var all: [EngineUpdate] { items.withLock { $0 } }
}

final class Collector: Sendable {
    private let box = UpdateBox()
    private let task: Task<Void, Never>

    init(_ stream: AsyncStream<EngineUpdate>) {
        let box = box
        task = Task {
            for await update in stream { box.append(update) }
        }
    }

    deinit { task.cancel() }

    var all: [EngineUpdate] { box.all }

    var appended: [Event] {
        all.flatMap { u -> [Event] in
            if case .eventsAppended(_, let events) = u { return events }
            return []
        }
    }

    var ended: SessionEndReason? {
        for u in all { if case .sessionEnded(let r) = u { return r } }
        return nil
    }

    var states: [ConnectionState] {
        all.compactMap { u in
            if case .connection(let s) = u { return s }
            return nil
        }
    }

    var streaming: [StreamingText] {
        all.flatMap { u -> [StreamingText] in
            switch u {
            case .streaming(_, let text): [text]
            case .streamingTexts(_, let texts): texts
            default: []
            }
        }
    }
}
