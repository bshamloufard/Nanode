import Foundation

/// Sends one HTTP request. The seam between ``APIClient`` / ``AuthSession``
/// and `URLSession`; tests put a stub here.
public protocol HTTPTransport: Sendable {
    /// The answer's body and response. Throws only when no answer came.
    /// Redirects are not followed (a redirect would take a token, a password
    /// or a refresh token elsewhere): a 3xx is the answer.
    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse)
    /// The same, following redirects when `followRedirects` (only for a
    /// signed URL, which carries no credential but itself).
    func send(_ request: URLRequest, followRedirects: Bool) async throws -> (Data, HTTPURLResponse)
    /// The response once its head arrives, and its body as it comes, in
    /// chunks (never whole in memory). The stream throws when the body is
    /// cut; ending its iteration (or cancelling) cancels the request.
    func stream(_ request: URLRequest, followRedirects: Bool) async throws
        -> (HTTPURLResponse, AsyncThrowingStream<Data, any Error>)
}

extension HTTPTransport {
    public func send(_ request: URLRequest, followRedirects: Bool) async throws -> (Data, HTTPURLResponse) {
        try await send(request)
    }

    /// For stubs: the whole body from ``send(_:followRedirects:)`` as one chunk.
    public func stream(_ request: URLRequest, followRedirects: Bool) async throws
        -> (HTTPURLResponse, AsyncThrowingStream<Data, any Error>)
    {
        let (data, response) = try await send(request, followRedirects: followRedirects)
        return (response, AsyncThrowingStream { c in
            if !data.isEmpty { c.yield(data) }
            c.finish()
        })
    }
}

/// `URLSession` with an ephemeral configuration: no cookies, no response
/// cache on disk (answers hold conversations), and no redirects followed
/// except where asked (a signed-URL download): a redirect must not take a
/// token, a password or a refresh token to another host.
public final class URLSessionHTTPTransport: HTTPTransport {
    private let session: URLSession

    public init(configuration: URLSessionConfiguration? = nil) {
        let config = configuration ?? {
            let c = URLSessionConfiguration.ephemeral
            c.httpShouldSetCookies = false
            c.httpCookieAcceptPolicy = .never
            c.urlCache = nil
            c.requestCachePolicy = .reloadIgnoringLocalCacheData
            c.waitsForConnectivity = false
            return c
        }()
        session = URLSession(configuration: config)
    }

    deinit { session.invalidateAndCancel() }

    public func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        try await send(request, followRedirects: false)
    }

    public func send(_ request: URLRequest, followRedirects: Bool) async throws -> (Data, HTTPURLResponse) {
        let delegate: (any URLSessionTaskDelegate)? = followRedirects ? nil : NoRedirects()
        let (data, response) = try await session.data(for: request, delegate: delegate)
        guard let http = response as? HTTPURLResponse else { throw URLError(.badServerResponse) }
        return (data, http)
    }
}

extension URLSessionHTTPTransport {
    public func stream(_ request: URLRequest, followRedirects: Bool) async throws
        -> (HTTPURLResponse, AsyncThrowingStream<Data, any Error>)
    {
        let delegate = StreamingDelegate(followRedirects: followRedirects)
        let task = session.dataTask(with: request)
        task.delegate = delegate
        let (stream, continuation) = AsyncThrowingStream.makeStream(of: Data.self, throwing: (any Error).self)
        continuation.onTermination = { _ in task.cancel() }
        delegate.body = continuation
        let response = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (head: CheckedContinuation<HTTPURLResponse, any Error>) in
                delegate.setHead(head)
                task.resume()
            }
        } onCancel: {
            task.cancel()
        }
        return (response, stream)
    }
}

/// One streaming request: the head to a continuation, the body chunks to a
/// stream as `URLSession` hands them over.
private final class StreamingDelegate: NSObject, URLSessionDataDelegate, @unchecked Sendable {
    // Callbacks come on the session's serial delegate queue; `head` is set
    // before the task resumes.
    private let lock = NSLock()
    private var head: CheckedContinuation<HTTPURLResponse, any Error>?
    var body: AsyncThrowingStream<Data, any Error>.Continuation?
    let followRedirects: Bool

    init(followRedirects: Bool) {
        self.followRedirects = followRedirects
    }

    func setHead(_ c: CheckedContinuation<HTTPURLResponse, any Error>) {
        lock.lock()
        head = c
        lock.unlock()
    }

    private func takeHead() -> CheckedContinuation<HTTPURLResponse, any Error>? {
        lock.lock()
        defer {
            head = nil
            lock.unlock()
        }
        return head
    }

    func urlSession(
        _ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
        completionHandler: @escaping @Sendable (URLSession.ResponseDisposition) -> Void
    ) {
        guard let http = response as? HTTPURLResponse else {
            takeHead()?.resume(throwing: URLError(.badServerResponse))
            completionHandler(.cancel)
            return
        }
        takeHead()?.resume(returning: http)
        completionHandler(.allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        body?.yield(data)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: (any Error)?) {
        if let error {
            takeHead()?.resume(throwing: error)
            body?.finish(throwing: error)
        } else {
            takeHead()?.resume(throwing: URLError(.badServerResponse))
            body?.finish()
        }
    }

    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest
    ) async -> URLRequest? {
        followRedirects ? request : nil
    }
}

private final class NoRedirects: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest
    ) async -> URLRequest? {
        nil
    }
}
