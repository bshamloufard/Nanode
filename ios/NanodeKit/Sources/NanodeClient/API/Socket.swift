import Foundation
import Synchronization

/// A frame from the server.
public enum SocketFrame: Sendable, Hashable {
    /// A text frame (JSON with an `op`).
    case text(String)
    /// A binary frame (terminal bytes), undecoded.
    case binary(Data)
}

/// The socket closed. `code` is the close code as a number (1006 when it
/// went away without one).
public struct SocketClosed: Error, Hashable, Sendable, CustomStringConvertible {
    public var code: Int
    public init(code: Int) { self.code = code }
    public var description: String { "socket closed (\(code))" }

    /// No close frame: the connection was lost.
    public static let abnormal = 1006
}

/// Opens client sockets. The seam between ``SyncEngine`` and
/// `URLSessionWebSocketTask`; tests put a scripted fake here.
public protocol SocketTransport: Sendable {
    /// Open a socket to `url` with `headers` (the `Authorization` header).
    /// Throws when it could not be opened.
    func connect(url: URL, headers: [String: String]) async throws -> any SocketConnection
}

/// One open socket.
public protocol SocketConnection: Sendable {
    /// The next frame. Throws ``SocketClosed`` when the socket closes (any
    /// other error means 1006).
    func receive() async throws -> SocketFrame
    /// Queue a text frame. Frames go in the order queued; a failure shows
    /// up as the socket closing on the next ``receive()``.
    func send(text: String)
    /// Queue a binary frame.
    func send(data: Data)
    /// Close with `code`; a pending ``receive()`` then throws.
    func close(code: Int)
}

/// `URLSessionWebSocketTask`.
public final class URLSessionSocketTransport: SocketTransport {
    private let configuration: URLSessionConfiguration

    public init(configuration: URLSessionConfiguration? = nil) {
        self.configuration =
            configuration
            ?? {
                let c = URLSessionConfiguration.ephemeral
                c.httpShouldSetCookies = false
                c.urlCache = nil
                c.waitsForConnectivity = false
                return c
            }()
    }

    public func connect(url: URL, headers: [String: String]) async throws -> any SocketConnection {
        let delegate = SocketDelegate()
        let session = URLSession(configuration: configuration, delegate: delegate, delegateQueue: nil)
        var request = URLRequest(url: url)
        request.timeoutInterval = 30
        for (name, value) in headers { request.setValue(value, forHTTPHeaderField: name) }
        let task = session.webSocketTask(with: request)
        // A JSON message is at most 1 MiB; leave room.
        task.maximumMessageSize = 4 << 20
        let connection = URLSessionSocketConnection(task: task, session: session, delegate: delegate)
        task.resume()
        do {
            try await delegate.waitUntilOpen()
        } catch {
            connection.close(code: 1000)
            throw error
        }
        return connection
    }
}

final class URLSessionSocketConnection: SocketConnection, @unchecked Sendable {
    // `URLSessionWebSocketTask` and `URLSession` are thread-safe.
    private let task: URLSessionWebSocketTask
    private let session: URLSession
    private let delegate: SocketDelegate
    /// Sends not yet completed, so a close goes after them (a `presence`
    /// sent just before closing must reach the server).
    private let pendingSends = SendCounter()

    init(task: URLSessionWebSocketTask, session: URLSession, delegate: SocketDelegate) {
        self.task = task
        self.session = session
        self.delegate = delegate
    }

    func receive() async throws -> SocketFrame {
        do {
            switch try await task.receive() {
            case .string(let text): return .text(text)
            case .data(let data): return .binary(data)
            @unknown default: return .binary(Data())
            }
        } catch {
            throw SocketClosed(code: await closeCode())
        }
    }

    /// The close code: from the delegate, else the task; a close frame can
    /// arrive just after the read fails, so wait a moment for it.
    private func closeCode() async -> Int {
        for _ in 0..<20 {
            if let code = delegate.closeCode { return code }
            let raw = task.closeCode.rawValue
            if raw != 0 { return raw }
            if delegate.completed { break }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return delegate.closeCode ?? (task.closeCode.rawValue != 0 ? task.closeCode.rawValue : SocketClosed.abnormal)
    }

    func send(text: String) {
        send(.string(text))
    }

    func send(data: Data) {
        send(.data(data))
    }

    private func send(_ message: URLSessionWebSocketTask.Message) {
        pendingSends.add(1)
        task.send(message) { [pendingSends] _ in pendingSends.add(-1) }
    }

    func close(code: Int) {
        let closeCode = URLSessionWebSocketTask.CloseCode(rawValue: code) ?? .normalClosure
        let task = task
        let session = session
        let pendingSends = pendingSends
        Task {
            // Let queued frames go first, for at most a second.
            for _ in 0..<50 where pendingSends.value > 0 {
                try? await Task.sleep(for: .milliseconds(20))
            }
            task.cancel(with: closeCode, reason: nil)
            session.finishTasksAndInvalidate()
        }
    }
}

final class SocketDelegate: NSObject, URLSessionWebSocketDelegate, @unchecked Sendable {
    private struct State {
        var opened = false
        var failure: (any Error)?
        var closeCode: Int?
        var completed = false
        var waiter: CheckedContinuation<Void, any Error>?
    }

    private let state = Mutex(State())

    var closeCode: Int? { state.withLock { $0.closeCode } }
    var completed: Bool { state.withLock { $0.completed } }

    func waitUntilOpen() async throws {
        try await withCheckedThrowingContinuation { (c: CheckedContinuation<Void, any Error>) in
            let ready: Result<Void, any Error>? = state.withLock { s in
                if s.opened { return .success(()) }
                if let f = s.failure { return .failure(f) }
                if s.completed { return .failure(SocketClosed(code: s.closeCode ?? SocketClosed.abnormal)) }
                s.waiter = c
                return nil
            }
            if let ready { c.resume(with: ready) }
        }
    }

    private func resolve(_ result: Result<Void, any Error>) {
        let waiter = state.withLock { s in
            defer { s.waiter = nil }
            return s.waiter
        }
        waiter?.resume(with: result)
    }

    func urlSession(
        _ session: URLSession, webSocketTask: URLSessionWebSocketTask, didOpenWithProtocol protocol: String?
    ) {
        state.withLock { $0.opened = true }
        resolve(.success(()))
    }

    func urlSession(
        _ session: URLSession, webSocketTask: URLSessionWebSocketTask,
        didCloseWith closeCode: URLSessionWebSocketTask.CloseCode, reason: Data?
    ) {
        state.withLock { $0.closeCode = closeCode.rawValue }
        resolve(.failure(SocketClosed(code: closeCode.rawValue)))
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: (any Error)?) {
        state.withLock { s in
            s.completed = true
            if let error, s.failure == nil { s.failure = error }
        }
        resolve(.failure(error.map { _ in SocketClosed(code: SocketClosed.abnormal) } ?? SocketClosed(code: 1000)))
    }

    /// A redirect would take the `Authorization` header elsewhere.
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}

final class SendCounter: Sendable {
    private let count = Mutex(0)
    func add(_ n: Int) { count.withLock { $0 += n } }
    var value: Int { count.withLock { $0 } }
}
