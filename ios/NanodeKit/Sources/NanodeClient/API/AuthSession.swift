import Foundation
import NanodeProto

/// Who is signed in. No token.
public struct SessionUser: Codable, Hashable, Sendable {
    public var userID: UUIDString
    public var email: String
    /// When the access token expires, in Unix seconds.
    public var expiresAt: Int64

    public init(userID: UUIDString, email: String, expiresAt: Int64) {
        self.userID = userID
        self.email = email
        self.expiresAt = expiresAt
    }
}

/// What ``AuthSession`` reports to whoever listens (the engine sends the
/// socket an `auth` op on `refreshed`, and stops on `ended`).
public enum AuthEvent: Sendable, Hashable {
    /// A new session was written to the Keychain; its access token expires
    /// at `expiresAt` (Unix seconds).
    case refreshed(expiresAt: Int64)
    /// The session ended; sign in again.
    case ended(SessionEndReason)
}

/// The Supabase session as kept in the Keychain (port of session.rs's
/// `Session`). Prints without its tokens.
struct StoredSession: Codable, Hashable, Sendable, CustomStringConvertible {
    var accessToken: Secret
    var refreshToken: Secret
    var expiresAt: Int64
    var userID: UUIDString
    var email: String

    enum CodingKeys: String, CodingKey {
        case accessToken = "access_token"
        case refreshToken = "refresh_token"
        case expiresAt = "expires_at"
        case userID = "user_id"
        case email
    }

    var user: SessionUser { SessionUser(userID: userID, email: email, expiresAt: expiresAt) }

    var description: String { "StoredSession(user_id: \(userID), expires_at: \(expiresAt))" }
}

/// The signed-in session: Supabase Auth over plain HTTPS, as
/// crates/nanode-cli/src/session.rs does it, with the session in the
/// Keychain (one item per server).
///
/// - One refresh at a time: callers that arrive during a refresh wait for
///   it (refresh tokens are single use).
/// - A refreshed session is written to the Keychain before its token is
///   returned to anyone.
/// - A refresh Supabase refuses (400/401) ends the session
///   (``AuthEvent/ended(_:)`` with `.signInAgain`); one that fails for the
///   network does not.
/// - Tokens, refresh tokens and passwords are never logged or put in an
///   error.
public actor AuthSession {
    /// A session is refreshed when it expires within this long.
    public static let refreshMargin: Int64 = 60

    public nonisolated let config: ServerConfig
    private let keychain: any KeychainStore
    private let http: any HTTPTransport
    private let clock: any EngineClock
    private let broadcaster = Broadcaster<AuthEvent>()

    private var current: StoredSession?
    /// The current session could not be written to the Keychain yet.
    private var unsaved = false
    private var refreshTask: Task<StoredSession, any Error>?
    private var refreshGeneration = 0
    private var endedReported = true

    public init(
        config: ServerConfig, keychain: any KeychainStore, http: any HTTPTransport = URLSessionHTTPTransport(),
        clock: any EngineClock = SystemClock()
    ) {
        self.config = config
        self.keychain = keychain
        self.http = http
        self.clock = clock
    }

    /// Refreshes and the end of the session, for every listener.
    public nonisolated var events: AsyncStream<AuthEvent> { broadcaster.stream() }

    /// The Keychain item of this server's session.
    nonisolated var keychainAccount: String { "session.\(config.cacheKey)" }

    /// Who is signed in, when anyone is.
    public var user: SessionUser? { current?.user }

    /// Load the stored session. `nil` when there is none (or it does not
    /// parse, in which case it is removed).
    @discardableResult
    public func restore() throws -> SessionUser? {
        guard let data = try keychain.read(keychainAccount) else { return current?.user }
        guard let session = try? NanodeJSON.decode(StoredSession.self, from: data) else {
            try? keychain.delete(keychainAccount)
            return nil
        }
        current = session
        unsaved = false
        endedReported = false
        return session.user
    }

    /// Sign in with an email and password (Supabase's password grant) and
    /// keep the session.
    @discardableResult
    public func signIn(email: String, password: String) async throws -> SessionUser {
        let body: JSONValue = ["email": .string(email), "password": .string(password)]
        let session = try await tokenRequest(grant: "password", body: body, secrets: [password])
        do {
            try keychain.write(keychainAccount, try NanodeJSON.encode(session))
        } catch {
            throw AuthError.keychain((error as? KeychainError)?.status ?? -1)
        }
        refreshTask?.cancel()
        refreshTask = nil
        refreshGeneration += 1
        current = session
        unsaved = false
        endedReported = false
        return session.user
    }

    /// Change the password. The old one is checked first by signing in
    /// with it, so a phone left unlocked is not enough to take the account;
    /// that fresh session (kept, as ``signIn(email:password:)`` keeps one)
    /// then sets the new one with Supabase's `PUT /auth/v1/user`.
    public func changePassword(from old: String, to new: String) async throws {
        guard let email = current?.email, !email.isEmpty else { throw AuthError.notSignedIn }
        try await signIn(email: email, password: old)
        guard let token = current?.accessToken else { throw AuthError.notSignedIn }
        var request = URLRequest(url: ServerConfig.join(config.supabaseURL, "/auth/v1/user"))
        request.httpMethod = "PUT"
        request.timeoutInterval = 30
        request.setValue(config.publishableKey, forHTTPHeaderField: "apikey")
        request.setValue("Bearer \(token.value)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONValue.object(["password": .string(new)]).jsonData()
        let data: Data
        let response: HTTPURLResponse
        do {
            (data, response) = try await http.send(request)
        } catch {
            throw AuthError.network(APIError.network(error).message)
        }
        guard (200..<300).contains(response.statusCode) else {
            let object = ((try? JSONValue(data: data)) ?? .null).objectValue ?? [:]
            var why = object["msg"]?.stringValue ?? object["message"]?.stringValue ?? "no reason given"
            if why.contains(new) || why.contains(old) { why = "no reason given" }
            throw AuthError.rejected(status: response.statusCode, message: String(why.prefix(200)))
        }
    }

    /// An access token with more than a minute left, refreshed first when
    /// it has less.
    public func accessToken() async throws -> Secret {
        guard let session = current else { throw AuthError.notSignedIn }
        if unsaved { try persist(session) }
        if session.expiresAt - clock.unixSeconds() > Self.refreshMargin {
            return session.accessToken
        }
        return try await refresh().accessToken
    }

    /// Refresh now (after a 401, a 4401, on the socket's schedule, before
    /// deleting the account). With `stale`, only when the current token is
    /// still that one: ten requests refused together make one refresh.
    @discardableResult
    public func forceRefresh(replacing stale: Secret? = nil) async throws -> Secret {
        guard let session = current else { throw AuthError.notSignedIn }
        if let stale, session.accessToken != stale, refreshTask == nil {
            if unsaved { try persist(session) }
            return session.accessToken
        }
        return try await refresh().accessToken
    }

    /// When the current access token expires (Unix seconds).
    public var expiresAt: Int64? { current?.expiresAt }

    /// Sign out: end the Supabase session (best effort), then remove the
    /// Keychain item. The `device_id` stays.
    public func signOut() async {
        if let session = current {
            var request = URLRequest(url: ServerConfig.join(config.supabaseURL, "/auth/v1/logout?scope=local"))
            request.httpMethod = "POST"
            request.timeoutInterval = 10
            request.setValue(config.publishableKey, forHTTPHeaderField: "apikey")
            request.setValue("Bearer \(session.accessToken.value)", forHTTPHeaderField: "Authorization")
            _ = try? await http.send(request)
        }
        end(.signedOut)
    }

    /// End the session for `reason`: forget it, remove the Keychain item and
    /// tell every listener (once).
    public func end(_ reason: SessionEndReason) {
        refreshTask?.cancel()
        refreshTask = nil
        refreshGeneration += 1
        current = nil
        unsaved = false
        try? keychain.delete(keychainAccount)
        if !endedReported {
            endedReported = true
            broadcaster.yield(.ended(reason))
        }
    }

    // MARK: - Refresh

    private func refresh() async throws -> StoredSession {
        if let running = refreshTask { return try await running.value }
        guard let session = current else { throw AuthError.notSignedIn }
        refreshGeneration += 1
        let generation = refreshGeneration
        let task = Task<StoredSession, any Error> {
            // Clear only this refresh: a newer one may have replaced it.
            defer { if self.refreshGeneration == generation { self.refreshTask = nil } }
            return try await self.performRefresh(from: session)
        }
        refreshTask = task
        return try await task.value
    }

    private func performRefresh(from old: StoredSession) async throws -> StoredSession {
        let body: JSONValue = ["refresh_token": .string(old.refreshToken.value)]
        let new: StoredSession
        do {
            new = try await tokenRequest(grant: "refresh_token", body: body, secrets: [old.refreshToken.value])
        } catch AuthError.rejected(let status, _) where status == 400 || status == 401 {
            if current?.refreshToken == old.refreshToken { end(.signInAgain) }
            throw AuthError.sessionEnded(.signInAgain)
        } catch AuthError.rejected(let status, let message) {
            throw AuthError.server(status: status, message: message)
        }
        // Signed out (or in again) while the request was out.
        guard current?.refreshToken == old.refreshToken else {
            throw current == nil ? AuthError.notSignedIn : AuthError.network("superseded")
        }
        current = new
        try persist(new)
        broadcaster.yield(.refreshed(expiresAt: new.expiresAt))
        return new
    }

    private func persist(_ session: StoredSession) throws {
        do {
            try keychain.write(keychainAccount, try NanodeJSON.encode(session))
            unsaved = false
        } catch {
            unsaved = true
            throw AuthError.keychain((error as? KeychainError)?.status ?? -1)
        }
    }

    // MARK: - Supabase

    private func tokenRequest(grant: String, body: JSONValue, secrets: [String]) async throws -> StoredSession {
        guard
            var parts = URLComponents(
                url: ServerConfig.join(config.supabaseURL, "/auth/v1/token"), resolvingAgainstBaseURL: false)
        else { throw AuthError.configuration("SUPABASE_URL") }
        parts.queryItems = [URLQueryItem(name: "grant_type", value: grant)]
        guard let url = parts.url else { throw AuthError.configuration("SUPABASE_URL") }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 30
        request.setValue(config.publishableKey, forHTTPHeaderField: "apikey")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try body.jsonData()
        let data: Data
        let response: HTTPURLResponse
        do {
            (data, response) = try await http.send(request)
        } catch {
            throw AuthError.network(APIError.network(error).message)
        }
        let value = (try? JSONValue(data: data)) ?? .null
        let object = value.objectValue ?? [:]
        guard (200..<300).contains(response.statusCode) else {
            // Auth's own body has `msg`; the gateway's has `message`.
            var why =
                object["msg"]?.stringValue ?? object["message"]?.stringValue
                ?? object["error_description"]?.stringValue ?? "no reason given"
            if secrets.contains(where: { !$0.isEmpty && why.contains($0) }) { why = "no reason given" }
            throw AuthError.rejected(status: response.statusCode, message: String(why.prefix(200)))
        }
        guard let access = object["access_token"]?.stringValue,
            let refresh = object["refresh_token"]?.stringValue,
            let user = object["user"]?.objectValue,
            let id = user["id"]?.stringValue.flatMap(UUIDString.init)
        else { throw AuthError.server(status: response.statusCode, message: "the answer is not a session") }
        // `expires_in` against this device's clock first: `expires_at` is
        // the server's clock, and a device clock an hour ahead would make
        // every token look expired (a refresh on every call).
        let expiresAt: Int64
        if let inSecs = object["expires_in"]?.int64Value {
            expiresAt = clock.unixSeconds() + inSecs
        } else if let at = object["expires_at"]?.int64Value {
            expiresAt = at
        } else {
            throw AuthError.server(status: response.statusCode, message: "the session has no expiry")
        }
        return StoredSession(
            accessToken: Secret(access), refreshToken: Secret(refresh), expiresAt: expiresAt, userID: id,
            email: user["email"]?.stringValue ?? "")
    }
}
