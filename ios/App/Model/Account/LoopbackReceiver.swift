import Foundation
import Network

/// Where OpenAI sends the sign-in sheet back to. A test hands in one of its own.
@MainActor
protocol ReceivesSignIn: AnyObject {
    /// Starts listening, and answers the redirect address to give OpenAI.
    func start() async throws -> String
    /// The callback, when it arrives; nil once stopped without one.
    func callback() async -> LoopbackReceiver.Callback?
    func stop()
}

/// One HTTP request to `http://127.0.0.1:<port>/auth/callback`, taken
/// while a ChatGPT sign-in is open.
///
/// OpenAI's sign-in returns only to a loopback address (it has no other
/// redirect for an open-source app, and no device-code flow), so the app
/// listens on one while the system's sign-in sheet is up. The sheet runs in
/// another process, but on this phone, so its request to `127.0.0.1`
/// reaches this listener. Only the loopback interface is bound; nothing on
/// the network can connect. The first request to the callback path is
/// answered with a page saying to go back to the app and handed over; any
/// other request (a favicon) is answered 404 and ignored.
@MainActor
final class LoopbackReceiver: ReceivesSignIn {
    /// The query of the callback request.
    struct Callback: Sendable {
        let items: [URLQueryItem]

        func value(_ name: String) -> String? {
            let found = items.filter { $0.name == name }
            return found.count == 1 ? found[0].value : nil
        }
    }

    enum Failure: Error {
        case couldNotListen
    }

    static let callbackPath = "/auth/callback"
    /// The most of a request read before giving up on it.
    private static let maxRequestBytes = 16 * 1024

    private var listener: NWListener?
    /// `start` waiting for the port.
    private var ready: CheckedContinuation<UInt16, any Error>?
    private var waiter: CheckedContinuation<Callback?, Never>?
    private var received: Callback?
    private var stopped = false

    /// Starts listening on `127.0.0.1` at a port the system picks, and
    /// answers the redirect address to give OpenAI.
    func start() async throws -> String {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: .any)
        parameters.acceptLocalOnly = true
        let listener: NWListener
        do {
            listener = try NWListener(using: parameters)
        } catch {
            throw Failure.couldNotListen
        }
        self.listener = listener
        listener.newConnectionHandler = { [weak self] connection in
            MainActor.assumeIsolated { self?.accept(connection) }
        }
        listener.stateUpdateHandler = { [weak self] state in
            MainActor.assumeIsolated { self?.listenerChanged(state) }
        }
        let port: UInt16 = try await withCheckedThrowingContinuation { continuation in
            ready = continuation
            listener.start(queue: .main)
        }
        return "http://127.0.0.1:\(port)\(Self.callbackPath)"
    }

    /// The callback, when it arrives; nil once stopped without one.
    func callback() async -> Callback? {
        if let received { return received }
        if stopped { return nil }
        return await withCheckedContinuation { waiter = $0 }
    }

    /// Stops listening. A wait still open answers nil.
    func stop() {
        stopped = true
        listener?.cancel()
        listener = nil
        waiter?.resume(returning: nil)
        waiter = nil
    }

    private func listenerChanged(_ state: NWListener.State) {
        guard let ready else { return }
        switch state {
        case .ready:
            self.ready = nil
            if let port = listener?.port?.rawValue {
                ready.resume(returning: port)
            } else {
                ready.resume(throwing: Failure.couldNotListen)
            }
        case .failed, .cancelled:
            self.ready = nil
            ready.resume(throwing: Failure.couldNotListen)
        default:
            break
        }
    }

    // MARK: Requests

    private func accept(_ connection: NWConnection) {
        connection.start(queue: .main)
        read(connection, buffer: Data())
    }

    private func read(_ connection: NWConnection, buffer: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 4096) { [weak self] data, _, done, error in
            MainActor.assumeIsolated {
                guard let self else { return connection.cancel() }
                var buffer = buffer
                if let data { buffer.append(data) }
                if let head = Self.head(of: buffer) {
                    self.answer(connection, target: head)
                } else if error != nil || done || buffer.count > Self.maxRequestBytes {
                    connection.cancel()
                } else {
                    self.read(connection, buffer: buffer)
                }
            }
        }
    }

    /// The request target of a complete request head: `GET <target> HTTP/1.1`.
    private static func head(of buffer: Data) -> String? {
        guard let end = buffer.range(of: Data("\r\n\r\n".utf8)),
            let text = String(data: buffer[..<end.lowerBound], encoding: .utf8),
            let line = text.split(separator: "\r\n", maxSplits: 1).first
        else { return nil }
        let parts = line.split(separator: " ")
        guard parts.count == 3, parts[0] == "GET" else { return "" }
        return String(parts[1])
    }

    private func answer(_ connection: NWConnection, target: String) {
        let components = URLComponents(string: target)
        let isCallback = components?.path == Self.callbackPath && received == nil && !stopped
        let response = isCallback ? Self.page : Self.notFound
        connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
        guard isCallback else { return }
        let callback = Callback(items: components?.queryItems ?? [])
        received = callback
        waiter?.resume(returning: callback)
        waiter = nil
    }

    private static let page: Data = {
        let body = """
            <!doctype html><html><head><meta charset="utf-8">\
            <meta name="viewport" content="width=device-width,initial-scale=1">\
            <title>Nanode</title></head>\
            <body style="font:17px -apple-system,sans-serif;background:#0a0a0a;color:#f2f2f2;\
            display:flex;align-items:center;justify-content:center;height:90vh;margin:0">\
            <p>Signed in. Go back to Nanode.</p></body></html>
            """
        let head =
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n"
            + "Cache-Control: no-store\r\nContent-Length: \(body.utf8.count)\r\nConnection: close\r\n\r\n"
        return Data((head + body).utf8)
    }()

    private static let notFound = Data("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".utf8)
}
