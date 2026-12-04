import Foundation
import NanodeProto
import Synchronization
import Testing

@testable import NanodeClient

/// Answers in-process for `URLSessionHTTPTransport`: `/redirect…` paths
/// redirect to `http://elsewhere.test/…`; everything else is a 200 with the
/// body `ok`. Every request's URL is recorded.
final class RedirectingProtocol: URLProtocol, @unchecked Sendable {
    static let seen = Mutex<[String]>([])

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let url = request.url!
        Self.seen.withLock { $0.append(url.absoluteString) }
        if url.path.hasPrefix("/redirect"), url.host != "elsewhere.test" {
            let target = URL(string: "http://elsewhere.test\(url.path)")!
            let response = HTTPURLResponse(
                url: url, statusCode: 302, httpVersion: "HTTP/1.1", headerFields: ["Location": target.absoluteString])!
            var next = URLRequest(url: target)
            next.httpMethod = request.httpMethod
            client?.urlProtocol(self, wasRedirectedTo: next, redirectResponse: response)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocolDidFinishLoading(self)
            return
        }
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data("ok".utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

@Suite(.serialized) struct TransportTests {
    func transport() -> URLSessionHTTPTransport {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [RedirectingProtocol.self]
        return URLSessionHTTPTransport(configuration: config)
    }

    /// Finding 4: no request but a signed-URL download follows a redirect,
    /// the Supabase password and refresh requests included.
    @Test func onlyADownloadFollowsARedirect() async throws {
        RedirectingProtocol.seen.withLock { $0.removeAll() }
        let http = transport()
        let config = ServerConfig(
            nanodeURL: URL(string: "http://nanode.test/redirect")!, supabaseURL: URL(string: "http://supabase.test/redirect")!,
            publishableKey: "k")
        let auth = AuthSession(config: config, keychain: InMemoryKeychain(), http: http, clock: InstantClock())
        await #expect(throws: AuthError.self) { try await auth.signIn(email: "e@x.test", password: "secret-pw") }

        var request = URLRequest(url: URL(string: "http://nanode.test/redirect/v1/me")!)
        request.setValue("Bearer token", forHTTPHeaderField: "Authorization")
        let (_, response) = try await http.send(request)
        #expect(response.statusCode == 302)
        #expect(!RedirectingProtocol.seen.withLock { $0 }.contains { $0.hasPrefix("http://elsewhere.test") })

        // A signed URL is its own credential: its redirect is followed.
        let api = APIClient(config: config, auth: auth, http: http, clock: InstantClock())
        let (data, _) = try await api.download(Secret("http://storage.test/redirect/object"))
        #expect(data == Data("ok".utf8))
        #expect(RedirectingProtocol.seen.withLock { $0 }.contains("http://elsewhere.test/redirect/object"))
    }

    /// The streaming download on the real transport: redirects followed for
    /// it, refused for anything else.
    @Test func theStreamingDownloadFollowsOnlyItsOwnRedirect() async throws {
        RedirectingProtocol.seen.withLock { $0.removeAll() }
        let http = transport()
        let config = ServerConfig(
            nanodeURL: URL(string: "http://nanode.test")!, supabaseURL: URL(string: "http://supabase.test")!,
            publishableKey: "k")
        let auth = AuthSession(config: config, keychain: InMemoryKeychain(), http: http, clock: InstantClock())
        let api = APIClient(config: config, auth: auth, http: http, clock: InstantClock())
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("nanode-stream-\(UUID())")
        defer { try? FileManager.default.removeItem(at: file) }
        let (bytes, _) = try await api.download(Secret("http://storage.test/redirect/object"), to: file)
        #expect(bytes == 2)
        #expect(try Data(contentsOf: file) == Data("ok".utf8))
        #expect(RedirectingProtocol.seen.withLock { $0 }.contains("http://elsewhere.test/redirect/object"))

        let (response, body) = try await http.stream(
            URLRequest(url: URL(string: "http://nanode.test/redirect/v1/me")!), followRedirects: false)
        #expect(response.statusCode == 302)
        for try await _ in body {}
    }
}
