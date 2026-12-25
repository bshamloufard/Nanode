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
        auth = AuthSession(
            config: server.config, keychain: InMemoryKeychain(), http: server.httpTransport, clock: clock)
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

    /// A 400 is never sent again unchanged, whatever its code; what may
    /// pass is.
    @Test func every400IsPermanent() {
        for code in ErrorCode.known where code.httpStatus == 400 {
            #expect(APIError(status: 400, code: code, message: "m").isPermanent, "\(code)")
        }
        for code in [ErrorCode.rateLimited, .unavailable, .internal, .githubError, .unauthorized] {
            #expect(!APIError(status: code.httpStatus ?? 0, code: code, message: "m").isPermanent, "\(code)")
        }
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

    @Test func theTaskRoutes() async throws {
        let id = UUIDString.random()
        let task = TaskInfo(
            taskID: "task 1/a", title: "Dev server", command: "npm run dev", state: .stopped, notify: false,
            startedAt: Timestamp(millisecondsSince1970: 1_000), endedAt: Timestamp(millisecondsSince1970: 4_200),
            outputBytes: 18_283)
        let output = TaskOutput(
            taskID: task.taskID, text: "ready\n", offset: 18_277, nextOffset: 18_283, totalBytes: 18_283,
            state: .running)
        let (api, stub) = scripted([
            (200, [:], encoded(TaskList(tasks: [task]))), (200, [:], encoded(output)), (200, [:], encoded(output)),
            (200, [:], encoded(TaskStopped(task: task))),
            (409, [:], errorBody("thread_not_active")), (404, [:], errorBody("not_found")),
            (503, [:], errorBody("unavailable")),
        ])
        try await api.auth.signIn(email: "dev@example.test", password: "pw-dev")

        #expect(try await api.tasks(id).tasks == [task])
        #expect(try await api.taskOutput(id, taskID: task.taskID) == output)
        _ = try await api.taskOutput(id, taskID: task.taskID, offset: 18_277, limit: taskOutputMaxBytes)
        #expect(try await api.stopTask(id, taskID: task.taskID).task == task)
        let sent = stub.requests.filter { $0.url?.host == "nanode.test" }
        #expect(
            sent.map { "\($0.httpMethod!) \($0.url!.absoluteString)" } == [
                "GET http://nanode.test/v1/threads/\(id)/tasks",
                "GET http://nanode.test/v1/threads/\(id)/tasks/task%201%2Fa/output",
                "GET http://nanode.test/v1/threads/\(id)/tasks/task%201%2Fa/output?offset=18277&limit=262144",
                "POST http://nanode.test/v1/threads/\(id)/tasks/task%201%2Fa/stop",
            ])

        // The routes' refusals keep their codes: asleep, gone, the machine not answering.
        let asleep = await #expect(throws: APIError.self) { try await api.tasks(id) }
        #expect(asleep?.code == .threadNotActive && asleep?.status == 409)
        let gone = await #expect(throws: APIError.self) { try await api.stopTask(id, taskID: "x") }
        #expect(gone?.code == .notFound)
        let unavailable = await #expect(throws: APIError.self) { try await api.taskOutput(id, taskID: "x") }
        #expect(unavailable?.code == .unavailable && unavailable?.status == 503)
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
