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
}

extension HTTPTransport {
    public func send(_ request: URLRequest, followRedirects: Bool) async throws -> (Data, HTTPURLResponse) {
        try await send(request)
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

private final class NoRedirects: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest
    ) async -> URLRequest? {
        nil
    }
}
