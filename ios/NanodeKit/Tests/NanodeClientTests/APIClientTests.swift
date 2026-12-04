import Foundation
import NanodeProto
import Synchronization
import Testing

@testable import NanodeClient

@Suite struct APIClientTests {
    let clock = InstantClock()
    let server: FakeServer
    let auth: AuthSession
    let api: APIClient

    init() async throws {
        server = FakeServer(clock: clock)
        auth = AuthSession(config: server.config, keychain: InMemoryKeychain(), http: server.httpTransport, clock: clock)
        api = APIClient(config: server.config, auth: auth, http: server.httpTransport, clock: clock)
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
    }

    /// An API on a stub that answers `/v1/...` with `answers`, in turn.
    func scripted(_ answers: [(Int, [String: String], Data)]) -> (APIClient, StubHTTP) {
        let queue = Mutex(answers)
        let server = server
        let stub = StubHTTP { request in
            if request.url?.host == "supabase.test" { return try await server.http(request) }
            return queue.withLock { $0.isEmpty ? (500, [:], Data()) : $0.removeFirst() }
        }
        let auth = AuthSession(config: server.config, keychain: InMemoryKeychain(), http: stub, clock: clock)
        return (APIClient(config: server.config, auth: auth, http: stub, clock: clock), stub)
    }

    @Test func everyCallCarriesTheBearerToken() async throws {
        _ = try await api.threads()
        let request = try #require(server.httpTransport.requests.last)
        #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer at-1")
        #expect(request.timeoutInterval == 30)
    }

    @Test func a401RefreshesOnceAndRetriesOnce() async throws {
        server.update { $0.force401Once = ["/v1/me"] }
        let me = try await api.me()
        #expect(me.userID == server.userID)
        #expect(server.refreshCount == 1)
        let gets = server.httpTransport.requests.filter { $0.url?.path == "/v1/me" }
        #expect(gets.map { $0.value(forHTTPHeaderField: "Authorization") } == ["Bearer at-1", "Bearer at-2"])
    }

    /// Finding 6: refused again right after a refresh ends the session.
    @Test func aSecond401EndsTheSession() async throws {
        let (api, stub) = scripted([(401, [:], errorBody("unauthorized")), (401, [:], errorBody("unauthorized"))])
        try await api.auth.signIn(email: "dev@example.test", password: "pw-dev")
        let events = collectAuthEvents(api.auth)
        await settle(10)
        await #expect(throws: APIError(status: 401, code: .unauthorized, message: "m")) { try await api.me() }
        #expect(stub.requests.filter { $0.url?.host == "nanode.test" }.count == 2)
        #expect(await api.auth.user == nil)
        try await eventually("ended") { events.all.last == .ended(.signInAgain) }
    }

    /// Finding 9: a Keychain or ended-session failure is not a refusal.
    @Test func signedOutIsNotPermanent() {
        #expect(!APIError.signedOut.isPermanent)
        #expect(!APIError(status: 0, code: .clientSignedOut, message: "keychain").isPermanent)
        #expect(APIError(status: 400, code: .invalidRequest, message: "m").isPermanent)
    }

    @Test func retryAfterIsHonouredThreeAttemptsInAll() async throws {
        let limited = (429, ["Retry-After": "2"], errorBody("rate_limited"))
        let (api, stub) = scripted([limited, limited, (200, [:], encoded(ModelList(models: [])))])
        try await api.auth.signIn(email: "dev@example.test", password: "pw-dev")
        #expect(try await api.models() == [])
        #expect(clock.sleeps == [.seconds(2), .seconds(2)])
        #expect(stub.requests.filter { $0.url?.host == "nanode.test" }.count == 3)

        let (api2, _) = scripted([
            (429, ["Retry-After": "100"], errorBody("rate_limited")), (429, [:], errorBody("rate_limited")),
            (429, [:], errorBody("rate_limited")),
        ])
        try await api2.auth.signIn(email: "dev@example.test", password: "pw-dev")
        let error = await #expect(throws: APIError.self) { try await api2.models() }
        #expect(error?.code == .rateLimited)
        #expect(error?.status == 429)
        // Capped at 30 seconds; 1 when absent.
        #expect(clock.sleeps.suffix(2) == [.seconds(30), .seconds(1)])
    }

    @Test func errorBodiesDecodeAndUnknownCodesAreKept() async throws {
        let (api, _) = scripted([
            (409, [:], errorBody("brand_new_code", "Something new.")), (502, [:], Data("<html>".utf8)),
        ])
        try await api.auth.signIn(email: "dev@example.test", password: "pw-dev")
        let error = await #expect(throws: APIError.self) { try await api.thread(.random()) }
        #expect(error?.code.rawValue == "brand_new_code")
        #expect(error?.code.isKnown == false)
        #expect(error?.status == 409)
        #expect(error?.message == "Something new.")
        let other = await #expect(throws: APIError.self) { try await api.models() }
        #expect(other?.status == 502)
        #expect(other?.code.rawValue == "http_502")
    }

    @Test func aSignedURLGetsNoAuthorizationAndStaysOutOfErrors() async throws {
        let seen = Mutex<URLRequest?>(nil)
        let stub = StubHTTP { request in
            seen.withLock { $0 = request }
            return (403, [:], Data())
        }
        let api = APIClient(config: server.config, auth: auth, http: stub, clock: clock)
        let url = Secret("http://storage.test/obj?X-Amz-Signature=deadbeef")
        let error = await #expect(throws: APIError.self) { try await api.download(url) }
        let request = try #require(seen.withLock { $0 })
        #expect(request.value(forHTTPHeaderField: "Authorization") == nil)
        #expect(request.allHTTPHeaderFields?.isEmpty ?? true)
        #expect(!String(describing: error).contains("deadbeef"))

        let failing = StubHTTP { _ in throw URLError(.timedOut) }
        let api2 = APIClient(config: server.config, auth: auth, http: failing, clock: clock)
        let error2 = await #expect(throws: APIError.self) { try await api2.download(url) }
        #expect(error2?.code == .clientNetwork)
        #expect(!String(describing: error2).contains("deadbeef"))
    }

    @Test func theDiffWaitsLonger() async throws {
        _ = try? await api.diff(.random())
        let request = try #require(server.httpTransport.requests.last)
        #expect(request.timeoutInterval == 100)
    }

    @Test func accountDeletingEndsTheSession() async throws {
        let events = collectAuthEvents(auth)
        server.update { $0.meError = (409, "account_deleting") }
        await #expect(throws: APIError.self) { try await api.me() }
        #expect(await auth.user == nil)
        try await eventually("ended") { events.all == [.ended(.accountDeleting)] }
    }

    @Test func theAccountCacheReadsThrough() async throws {
        let store = try Store()
        #expect(api.cachedMe() == nil)
        api.attach(store: store)
        #expect(api.cachedMe() == nil)
        let me = try await api.me()
        #expect(api.cachedMe() == me)
        api.attach(store: nil)
        #expect(api.cachedMe() == nil)
    }

    @Test func noAnswerIsANetworkErrorWithoutTheURL() async throws {
        let stub = StubHTTP { request in
            if request.url?.host == "supabase.test" { return try await self.server.http(request) }
            throw URLError(.notConnectedToInternet)
        }
        let api = APIClient(config: server.config, auth: auth, http: stub, clock: clock)
        let error = await #expect(throws: APIError.self) { try await api.threads() }
        #expect(error?.isNetwork == true)
        #expect(error?.status == 0)
    }
}
