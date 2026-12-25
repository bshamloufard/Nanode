import Foundation
import NanodeClient
import NanodeProto
import Synchronization
import Testing

/// The control plane as the account's controllers see it: each route
/// answers what the test told it to, and keeps what it was sent.
final class AccountServer: HTTPTransport {
    struct Answer: Sendable {
        var status = 200
        var body = "{}"
        var headers: [String: String] = [:]
        /// No answer at all.
        var isLost = false

        static func ok(_ body: String = "{}") -> Answer { Answer(body: body) }
        static func refusal(_ status: Int, _ code: String, _ message: String = "", retryAfter: Int? = nil) -> Answer {
            Answer(
                status: status, body: #"{"error":{"code":"\#(code)","message":"\#(message)"}}"#,
                headers: retryAfter.map { ["Retry-After": "\($0)"] } ?? [:])
        }
        static let lost = Answer(isLost: true)
    }

    private struct State {
        var answers: [String: Answer] = [:]
        var sent: [(route: String, body: String)] = []
        /// Routes that answer only once the test lets them.
        var held: Set<String> = []
    }
    private let state = Mutex(State())

    /// What `route` ("PUT /v1/secrets/A") answers from now on.
    func answer(_ route: String, _ answer: Answer) { state.withLock { $0.answers[route] = answer } }
    func hold(_ route: String) { state.withLock { _ = $0.held.insert(route) } }
    func letGo(_ route: String) { state.withLock { _ = $0.held.remove(route) } }
    /// The bodies `route` was sent, in order.
    func sent(_ route: String) -> [String] { state.withLock { s in s.sent.filter { $0.route == route }.map(\.body) } }

    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let url = try #require(request.url)
        let route = "\(request.httpMethod ?? "GET") \(url.path)"
        let answer = state.withLock { s in
            s.sent.append((route, request.httpBody.map { String(decoding: $0, as: UTF8.self) } ?? ""))
            return url.host == "supabase.test" ? .ok(Self.session) : s.answers[route] ?? .refusal(500, "internal")
        }
        while state.withLock({ $0.held.contains(route) }) { try await Task.sleep(for: .milliseconds(2)) }
        if answer.isLost { throw URLError(.cannotConnectToHost) }
        let response = try #require(
            HTTPURLResponse(
                url: url, statusCode: answer.status, httpVersion: nil, headerFields: answer.headers))
        return (Data(answer.body.utf8), response)
    }

    private static let session = """
        {"access_token":"nanode-dummy-access","refresh_token":"nanode-dummy-refresh","expires_in":3600,
         "user":{"id":"00000000-0000-4000-8000-000000000001","email":"dev@example.test"}}
        """

    /// A signed-in client of this server, which does not wait between tries.
    func client() async throws -> APIClient {
        let config = NanodeClient.ServerConfig(
            nanodeURL: try #require(URL(string: "https://nanode.test")),
            supabaseURL: try #require(URL(string: "https://supabase.test")), publishableKey: "nanode-dummy-key")
        let auth = AuthSession(config: config, keychain: InMemoryKeychain(), http: self, clock: HastyClock())
        try await auth.signIn(email: "dev@example.test", password: "nanode-dummy-password")
        return APIClient(config: config, auth: auth, http: self, clock: HastyClock())
    }
}

/// The time it is, and no patience.
private struct HastyClock: EngineClock {
    func now() -> Date { Date() }
    func uptime() -> Duration { .seconds(ProcessInfo.processInfo.systemUptime) }
    func sleep(for duration: Duration) async throws { try Task.checkCancellation() }
}

/// Waits until `condition` holds, and says what did not come.
@MainActor
func waitFor(
    _ what: String, atMost limit: Duration = .seconds(20), sourceLocation: SourceLocation = #_sourceLocation,
    _ condition: () -> Bool
) async throws {
    let deadline = ContinuousClock.now + limit
    while !condition() {
        try #require(ContinuousClock.now < deadline, "timed out waiting for \(what)", sourceLocation: sourceLocation)
        try await Task.sleep(for: .milliseconds(3))
    }
}
