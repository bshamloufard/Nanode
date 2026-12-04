import Foundation
import NanodeProto
import Synchronization
import Testing

@testable import NanodeClient

/// A Keychain that lets a test look at what it holds at any moment.
final class SpyKeychain: KeychainStore {
    let inner = InMemoryKeychain()
    private let writes = Mutex(0)
    var writeCount: Int { writes.withLock { $0 } }
    func read(_ account: String) throws -> Data? { try inner.read(account) }
    func write(_ account: String, _ data: Data) throws {
        try inner.write(account, data)
        writes.withLock { $0 += 1 }
    }
    func delete(_ account: String) throws { try inner.delete(account) }

    func storedAccessToken(_ account: String) -> String? {
        guard let data = try? inner.read(account) else { return nil }
        return (try? NanodeJSON.decode(StoredSession.self, from: data))?.accessToken.value
    }
}

final class AuthEventBox: Sendable {
    private let items = Mutex<[AuthEvent]>([])
    func append(_ e: AuthEvent) { items.withLock { $0.append(e) } }
    var all: [AuthEvent] { items.withLock { $0 } }
}

func collectAuthEvents(_ auth: AuthSession) -> AuthEventBox {
    let box = AuthEventBox()
    let stream = auth.events
    Task { for await e in stream { box.append(e) } }
    return box
}

@Suite struct AuthTests {
    let clock = ManualClock()
    let server: FakeServer
    let keychain = SpyKeychain()
    let auth: AuthSession

    init() {
        server = FakeServer(clock: clock)
        auth = AuthSession(config: server.config, keychain: keychain, http: server.httpTransport, clock: clock)
    }

    @Test func signInKeepsTheSessionInTheKeychain() async throws {
        let user = try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        #expect(user.userID == server.userID)
        let account = auth.keychainAccount
        #expect(account == "session.\(server.config.cacheKey)")
        let data = try #require(try keychain.read(account))
        let text = String(decoding: data, as: UTF8.self)
        #expect(text.contains("at-1"))
        #expect(!text.contains("pw-dev"))
        // A restored session is the same one.
        let other = AuthSession(config: server.config, keychain: keychain, http: server.httpTransport, clock: clock)
        #expect(try await other.restore()?.userID == server.userID)
        #expect(try await other.accessToken().value == "at-1")
        // Nothing prints a token.
        let stored = try NanodeJSON.decode(StoredSession.self, from: data)
        #expect(!String(describing: stored).contains("at-1"))
        #expect(!String(reflecting: stored).contains("rt-1"))
    }

    @Test func aWrongPasswordIsRefusedWithoutEchoingIt() async throws {
        await #expect(throws: AuthError.rejected(status: 400, message: "Invalid login credentials")) {
            try await auth.signIn(email: "dev@example.test", password: "wrong")
        }
        #expect(await auth.user == nil)
    }

    @Test func aTokenNearExpiryIsRefreshedFirst() async throws {
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        #expect(try await auth.accessToken().value == "at-1")
        clock.advance(by: .seconds(3600 - 61))
        #expect(try await auth.accessToken().value == "at-1")
        #expect(server.refreshCount == 0)
        clock.advance(by: .seconds(2))
        #expect(try await auth.accessToken().value == "at-2")
        #expect(server.refreshCount == 1)
        #expect(keychain.storedAccessToken(auth.keychainAccount) == "at-2")
    }

    @Test func tenConcurrentCallersMakeOneRefresh() async throws {
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        server.update { $0.refreshMode = .gated }
        clock.advance(by: .seconds(3600))
        let auth = auth
        let tokens = Mutex<[String]>([])
        await withTaskGroup(of: Void.self) { group in
            for _ in 0..<10 {
                group.addTask {
                    if let t = try? await auth.accessToken() { tokens.withLock { $0.append(t.value) } }
                }
            }
            try? await eventually("the refresh to start") { self.server.refreshCount == 1 }
            await settle()
            server.releaseRefresh()
        }
        #expect(server.refreshCount == 1)
        #expect(tokens.withLock { $0 } == Array(repeating: "at-2", count: 10))
    }

    @Test func theKeychainHoldsTheNewSessionBeforeTheTokenIsUsed() async throws {
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        let keychain = keychain
        let account = auth.keychainAccount
        server.update { s in s.keychainCheck = { bearer in keychain.storedAccessToken(account) == bearer } }
        let api = APIClient(config: server.config, auth: auth, http: server.httpTransport, clock: clock)
        clock.advance(by: .seconds(3590))
        _ = try await api.me()
        #expect(server.refreshCount == 1)
        #expect(server.state.withLock { $0.tokenUseViolations } == 0)
        #expect(keychain.storedAccessToken(account) == "at-2")
    }

    @Test func aRefusedRefreshEndsTheSession() async throws {
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        let events = collectAuthEvents(auth)
        await settle(10)
        server.update { $0.refreshMode = .refuse(400) }
        clock.advance(by: .seconds(3600))
        await #expect(throws: AuthError.sessionEnded(.signInAgain)) { try await auth.accessToken() }
        #expect(await auth.user == nil)
        #expect(try keychain.read(auth.keychainAccount) == nil)
        try await eventually("ended") { events.all == [.ended(.signInAgain)] }
    }

    @Test func aRefreshThatFailsForTheNetworkDoesNotEndIt() async throws {
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        let events = collectAuthEvents(auth)
        server.update { $0.refreshMode = .network }
        clock.advance(by: .seconds(3600))
        await #expect(throws: AuthError.self) { try await auth.accessToken() }
        #expect(await auth.user != nil)
        #expect(keychain.storedAccessToken(auth.keychainAccount) == "at-1")
        // It works once the network is back.
        server.update { $0.refreshMode = .ok }
        #expect(try await auth.accessToken().value == "at-2")
        await settle(10)
        #expect(!events.all.contains { if case .ended = $0 { true } else { false } })
    }

    @Test func aKeychainThatRefusesTheRefreshedSessionHoldsTheToken() async throws {
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        clock.advance(by: .seconds(3600))
        keychain.inner.failWrites = true
        await #expect(throws: AuthError.self) { try await auth.accessToken() }
        // The refresh token was used: the new session stays in memory and is
        // written before its token is handed out.
        await #expect(throws: AuthError.self) { try await auth.accessToken() }
        keychain.inner.failWrites = false
        #expect(try await auth.accessToken().value == "at-2")
        #expect(keychain.storedAccessToken(auth.keychainAccount) == "at-2")
        #expect(server.refreshCount == 1)
    }

    @Test func signOutForgetsTheSessionButNotTheDevice() async throws {
        let device = try DeviceIdentity.deviceID(keychain: keychain)
        #expect(UUIDString(device)?.rawValue == device)
        #expect(try DeviceIdentity.deviceID(keychain: keychain) == device)
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        await auth.signOut()
        #expect(await auth.user == nil)
        #expect(try keychain.read(auth.keychainAccount) == nil)
        #expect(try DeviceIdentity.deviceID(keychain: keychain) == device)
        let logout = server.httpTransport.requests.last { $0.url?.path == "/auth/v1/logout" }
        #expect(logout?.url?.query == "scope=local")
    }

    /// Finding 12: a superseded refresh's clean-up must not clear the newer
    /// refresh, or the next caller starts a second one with the same token.
    @Test func aSupersededRefreshDoesNotClearTheNewerOne() async throws {
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        server.update { $0.refreshMode = .gated }
        clock.advance(by: .seconds(3600))
        let auth = auth
        let a = Task { try await auth.accessToken() }
        try await eventually("refresh A out") { self.server.refreshCount == 1 }
        try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        clock.advance(by: .seconds(3600))
        let b = Task { try await auth.accessToken() }
        try await eventually("refresh B out") { self.server.refreshCount == 2 && self.server.refreshGate.waiting == 2 }
        server.releaseRefresh()
        _ = await a.result
        let c = Task { try await auth.accessToken() }
        await settle()
        #expect(server.refreshCount == 2)
        server.releaseRefresh()
        server.releaseRefresh()
        let tb = try await b.value
        let tc = try await c.value
        #expect(tb == tc)
        #expect(await auth.user != nil)
    }

    /// A device clock far ahead of the server's must not make every token
    /// look expired: the expiry is `expires_in` from now.
    @Test func expiryIsCountedFromThisDevicesClock() async throws {
        let user = try await auth.signIn(email: "dev@example.test", password: "pw-dev")
        #expect(user.expiresAt == clock.unixSeconds() + 3600)
    }
}
