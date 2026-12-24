import Foundation
import NanodeProto
import Synchronization

/// The control plane's HTTP API (client-protocol.md, HTTP API), typed with
/// NanodeProto. A port of crates/nanode-cli/src/api.rs.
///
/// - `Authorization: Bearer` on every call; on 401 the session is refreshed
///   once and the call made once more.
/// - 429: waits `Retry-After` (at most 30 seconds; 1 when absent) and tries
///   again, three attempts in all.
/// - Any other refusal is thrown as ``APIError`` with the contract's code
///   (kept when unknown). `not_allowed` and `account_deleting` also end the
///   session (``AuthSession/end(_:)``).
/// - No answer is thrown as ``APIError`` with `client.network`; nothing is
///   sent again by itself (the outbox and the engine decide).
/// - 30-second timeouts, 100 for the diff.
/// - The token goes to the control plane only: ``download(_:)`` sends none.
///
/// Every method throws ``APIError`` and nothing else.
public final class APIClient: Sendable {
    public let config: ServerConfig
    public let auth: AuthSession
    private let http: any HTTPTransport
    private let clock: any EngineClock
    private let store = Mutex<Store?>(nil)

    static let attempts = 3
    static let maxRetryAfter: Duration = .seconds(30)
    static let timeout: TimeInterval = 30
    static let diffTimeout: TimeInterval = 100

    public init(
        config: ServerConfig, auth: AuthSession, http: any HTTPTransport = URLSessionHTTPTransport(),
        clock: any EngineClock = SystemClock()
    ) {
        self.config = config
        self.auth = auth
        self.http = http
        self.clock = clock
    }

    /// The store whose `account` table caches ``me()``, ``models()``,
    /// ``githubRepos()`` and ``usage(from:to:)`` (set once signed in; `nil`
    /// to stop caching, e.g. after a wipe).
    public func attach(store: Store?) {
        self.store.withLock { $0 = store }
    }

    // MARK: - Threads

    /// `GET /v1/threads`, newest activity first.
    public func threads(includeArchived: Bool = false) async throws -> [NanodeThread] {
        try await threadsRaw(includeArchived: includeArchived).map(\.thread)
    }

    /// The same, each thread with its JSON as received (unknown fields kept,
    /// for the store).
    func threadsRaw(includeArchived: Bool) async throws -> [(thread: NanodeThread, raw: Data)] {
        let query = ListThreadsQuery(includeArchived: includeArchived ? true : nil).queryItems
        let (_, data) = try await call("GET", "/v1/threads", query: query)
        guard let list = try? JSONValue(data: data).objectValue?["threads"]?.arrayValue else {
            throw APIError.decoding("GET /v1/threads")
        }
        return try list.map { value in
            guard let thread = try? value.decode(as: NanodeThread.self), let raw = try? value.jsonData() else {
                throw APIError.decoding("GET /v1/threads")
            }
            return (thread, raw)
        }
    }

    /// `POST /v1/threads`. 201 when created, 200 when the same `id` was
    /// already created by this user (the body is then ignored).
    public func createThread(_ body: CreateThreadRequest) async throws -> (thread: NanodeThread, created: Bool) {
        let (status, thread, _) = try await createThreadRaw(body)
        return (thread, status == 201)
    }

    func createThreadRaw(_ body: CreateThreadRequest) async throws -> (Int, NanodeThread, Data) {
        let (status, data) = try await call("POST", "/v1/threads", body: body)
        return (status, try decode(NanodeThread.self, data, "POST /v1/threads"), data)
    }

    /// `GET /v1/threads/{id}`.
    public func thread(_ id: UUIDString) async throws -> NanodeThread {
        try await typed("GET", "/v1/threads/\(id)")
    }

    /// `PATCH /v1/threads/{id}`.
    public func patchThread(_ id: UUIDString, _ patch: PatchThreadRequest) async throws -> NanodeThread {
        try await typed("PATCH", "/v1/threads/\(id)", body: patch)
    }

    /// `DELETE /v1/threads/{id}` (202; the thread goes to `deleting`).
    public func deleteThread(_ id: UUIDString) async throws {
        _ = try await call("DELETE", "/v1/threads/\(id)")
    }

    /// `PUT /v1/threads/{id}/read` (never moves backwards).
    public func markRead(_ id: UUIDString, seq: Int64) async throws {
        _ = try await call("PUT", "/v1/threads/\(id)/read", body: MarkReadRequest(seq: seq))
    }

    /// `GET /v1/threads/{id}/events`.
    public func events(_ id: UUIDString, _ query: EventsQuery) async throws -> EventsPage {
        try await typed("GET", "/v1/threads/\(id)/events", query: query.queryItems)
    }

    /// `POST /v1/threads/{id}/messages`; the same `client_msg_id` again
    /// answers the original `seq`.
    public func sendMessage(_ id: UUIDString, _ message: NewMessage) async throws -> MessageAccepted {
        try await typed("POST", "/v1/threads/\(id)/messages", body: message)
    }

    /// `POST /v1/threads/{id}/abort`.
    public func abort(_ id: UUIDString) async throws {
        _ = try await call("POST", "/v1/threads/\(id)/abort")
    }

    /// `POST /v1/threads/{id}/pause`: pause an idle `active` thread now. 409
    /// `turn_open` while a turn runs.
    public func pause(_ id: UUIDString) async throws {
        _ = try await call("POST", "/v1/threads/\(id)/pause")
    }

    /// `POST /v1/threads/{id}/wake`: start a paused or shut-down thread's
    /// machine without a message (a pausing one once its pause ends). 202;
    /// nothing to do for one that runs or is starting.
    public func wake(_ id: UUIDString) async throws {
        _ = try await call("POST", "/v1/threads/\(id)/wake")
    }

    /// `POST /v1/threads/{id}/approvals/{approval_id}`.
    public func decide(_ id: UUIDString, approvalID: UUIDString, decision: ApprovalDecision) async throws {
        _ = try await call(
            "POST", "/v1/threads/\(id)/approvals/\(approvalID)", body: DecideApprovalRequest(decision: decision))
    }

    /// `GET /v1/threads/{id}/artifacts/{artifact_id}/url`: a signed URL,
    /// good for five minutes. Keep it in memory only.
    public func artifactURL(_ id: UUIDString, artifactID: UUIDString) async throws -> SignedURL {
        try await typed("GET", "/v1/threads/\(id)/artifacts/\(artifactID)/url")
    }

    /// `GET /v1/threads/{id}/usage`.
    public func threadUsage(_ id: UUIDString) async throws -> Usage {
        try await typed("GET", "/v1/threads/\(id)/usage")
    }

    /// `GET /v1/threads/{id}/files` (the workspace without `path`); needs an
    /// `active` thread.
    public func files(_ id: UUIDString, path: String? = nil) async throws -> FilesResponse {
        try await typed("GET", "/v1/threads/\(id)/files", query: path.map { FilesQuery(path: $0).queryItems } ?? [])
    }

    /// `GET /v1/threads/{id}/diff`; may take up to 65 seconds.
    public func diff(_ id: UUIDString) async throws -> DiffResponse {
        try await typed("GET", "/v1/threads/\(id)/diff", timeout: Self.diffTimeout)
    }

    /// `GET /v1/threads/{id}/tasks`: the running tasks and the ended ones the
    /// machine still remembers. Needs an `active` thread (else 409
    /// `thread_not_active`; it never wakes one).
    public func tasks(_ id: UUIDString) async throws -> TaskList {
        try await typed("GET", "/v1/threads/\(id)/tasks")
    }

    /// `GET /v1/threads/{id}/tasks/{task_id}/output`: a slice of a task's log,
    /// the last `limit` bytes without `offset`. Needs an `active` thread.
    public func taskOutput(
        _ id: UUIDString, taskID: String, offset: Int64? = nil, limit: Int64? = nil
    ) async throws -> TaskOutput {
        try await typed(
            "GET", "/v1/threads/\(id)/tasks/\(Self.segment(taskID))/output",
            query: TaskOutputQuery(offset: offset, limit: limit).queryItems)
    }

    /// `POST /v1/threads/{id}/tasks/{task_id}/stop`: stops a running task;
    /// safe to repeat. Needs an `active` thread.
    public func stopTask(_ id: UUIDString, taskID: String) async throws -> TaskStopped {
        try await typed("POST", "/v1/threads/\(id)/tasks/\(Self.segment(taskID))/stop")
    }

    /// `POST /v1/threads/{id}/desktop/live-view`: a signed URL that is the
    /// credential to the desktop. Keep it in memory only.
    public func liveView(_ id: UUIDString) async throws -> LiveView {
        try await typed("POST", "/v1/threads/\(id)/desktop/live-view")
    }

    /// `POST /v1/threads/{id}/desktop/control`.
    public func desktopControl(_ id: UUIDString, holder: ControlHolder) async throws {
        _ = try await call("POST", "/v1/threads/\(id)/desktop/control", body: DesktopControlRequest(holder: holder))
    }

    /// `POST /v1/threads/{id}/desktop/keepalive`: the user still drives the
    /// desktop, so its machine stays awake. Only while the user holds control.
    public func desktopKeepalive(_ id: UUIDString) async throws {
        _ = try await call("POST", "/v1/threads/\(id)/desktop/keepalive")
    }

    // MARK: - Account

    /// `GET /v1/me`, kept in the account cache.
    public func me() async throws -> Me {
        let me: Me = try await typed("GET", "/v1/me")
        cache("me", me)
        return me
    }

    /// The last ``me()`` answer, from the store.
    public func cachedMe() -> Me? { cached("me") }

    /// `PATCH /v1/me/settings`; the cached `me` is updated with the answer.
    public func patchSettings(_ patch: SettingsPatch) async throws -> Settings {
        let settings: Settings = try await typed("PATCH", "/v1/me/settings", body: patch)
        if var me = cachedMe() {
            me.settings = settings
            cache("me", me)
        }
        return settings
    }

    /// `GET /v1/usage` between `from` (inclusive) and `to` (exclusive),
    /// kept in the account cache.
    public func usage(from: Date? = nil, to: Date? = nil) async throws -> UsageReport {
        let query = UsageQuery(from: from.map(Timestamp.init), to: to.map(Timestamp.init))
        let report: UsageReport = try await typed("GET", "/v1/usage", query: query.queryItems)
        cache("usage", report)
        return report
    }

    /// The last ``usage(from:to:)`` answer, from the store.
    public func cachedUsage() -> UsageReport? { cached("usage") }

    /// `GET /v1/models`, kept in the account cache.
    public func models() async throws -> [ModelInfo] {
        let list: ModelList = try await typed("GET", "/v1/models")
        cache("models", list)
        return list.models
    }

    /// The last ``models()`` answer, from the store.
    public func cachedModels() -> [ModelInfo]? { (cached("models") as ModelList?)?.models }

    /// `DELETE /v1/me`: refreshes the session first (the token must be at
    /// most 5 minutes old), then starts deleting the account (202). The
    /// caller then signs out without the device call.
    public func deleteAccount() async throws {
        do {
            try await auth.forceRefresh()
        } catch {
            throw Self.authError(error)
        }
        _ = try await call("DELETE", "/v1/me")
    }

    /// `PUT /v1/devices/{device_id}`: registers for push.
    public func putDevice(_ deviceID: String, _ body: RegisterDeviceRequest) async throws {
        _ = try await call("PUT", "/v1/devices/\(Self.segment(deviceID))", body: body)
    }

    /// `DELETE /v1/devices/{device_id}`.
    public func deleteDevice(_ deviceID: String) async throws {
        _ = try await call("DELETE", "/v1/devices/\(Self.segment(deviceID))")
    }

    /// `PUT /v1/devices/{device_id}/activity`: the Live Activity this device
    /// shows, from now on told what the agents do.
    public func putLiveActivity(_ deviceID: String, _ body: RegisterLiveActivityRequest) async throws {
        _ = try await call("PUT", "/v1/devices/\(Self.segment(deviceID))/activity", body: body)
    }

    /// `DELETE /v1/devices/{device_id}/activity`: it is gone.
    public func deleteLiveActivity(_ deviceID: String) async throws {
        _ = try await call("DELETE", "/v1/devices/\(Self.segment(deviceID))/activity")
    }

    // MARK: - GitHub

    /// `GET /v1/github/repos`, kept in the account cache.
    public func githubRepos() async throws -> GitHubRepos {
        let repos: GitHubRepos = try await typed("GET", "/v1/github/repos")
        cache("github_repos", repos)
        return repos
    }

    /// The last ``githubRepos()`` answer, from the store.
    public func cachedGitHubRepos() -> GitHubRepos? { cached("github_repos") }

    /// `GET /v1/github/install-url`: two linking URLs (credentials for ten
    /// minutes; never stored).
    public func githubInstallURL() async throws -> InstallURL {
        try await typed("GET", "/v1/github/install-url")
    }

    /// `POST /v1/github/link` with the code the linking page showed.
    public func githubLink(code: Secret) async throws {
        _ = try await call("POST", "/v1/github/link", body: GitHubLinkRequest(code: code))
    }

    /// `DELETE /v1/github/link`.
    public func githubUnlink() async throws {
        _ = try await call("DELETE", "/v1/github/link")
    }

    // MARK: - Model accounts

    /// `GET /v1/model-accounts`, kept in the account cache (no credential is
    /// in it: the server never returns one).
    public func modelAccounts() async throws -> [ProviderAccount] {
        let list: ProviderAccountList = try await typed("GET", "/v1/model-accounts")
        cache("model_accounts", list)
        return list.providers
    }

    /// The last ``modelAccounts()`` answer, from the store.
    public func cachedModelAccounts() -> [ProviderAccount]? {
        (cached("model_accounts") as ProviderAccountList?)?.providers
    }

    /// `PUT /v1/model-accounts/{provider}/api-key`: the server checks the
    /// key with the provider before it keeps it.
    public func putAPIKey(provider: ModelProvider, key: Secret) async throws -> ProviderAccount {
        try await typed(
            "PUT", "/v1/model-accounts/\(Self.segment(provider.rawValue))/api-key", body: PutAPIKeyRequest(key: key))
    }

    /// `POST /v1/model-accounts/openai/chatgpt`: where the user signs in to
    /// ChatGPT (a credential for ten minutes; never stored).
    public func startChatGPTSignIn(redirectURI: String) async throws -> ChatGPTSignInStart {
        try await typed("POST", "/v1/model-accounts/openai/chatgpt", body: ChatGPTSignInRequest(redirectURI: redirectURI))
    }

    /// `POST /v1/model-accounts/openai/chatgpt/finish` with what OpenAI sent back.
    public func finishChatGPTSignIn(_ finish: ChatGPTSignInFinish) async throws -> ProviderAccount {
        try await typed("POST", "/v1/model-accounts/openai/chatgpt/finish", body: finish)
    }

    /// `DELETE /v1/model-accounts/{provider}/api-key`: forgets the user's key.
    public func deleteAPIKey(provider: ModelProvider) async throws {
        _ = try await call("DELETE", "/v1/model-accounts/\(Self.segment(provider.rawValue))/api-key")
    }

    /// `DELETE /v1/model-accounts/openai/chatgpt`: forgets the ChatGPT
    /// sign-in and asks OpenAI to end it.
    public func deleteChatGPT() async throws {
        _ = try await call("DELETE", "/v1/model-accounts/openai/chatgpt")
    }

    /// `PUT /v1/model-accounts/anthropic/claude-plan`: keeps the token
    /// `claude setup-token` printed, for Claude Code in the user's own
    /// machines (decision 0032). The server checks only its shape.
    public func putClaudePlan(token: Secret) async throws -> ProviderAccount {
        try await typed("PUT", "/v1/model-accounts/anthropic/claude-plan", body: PutClaudePlanRequest(token: token))
    }

    /// `DELETE /v1/model-accounts/anthropic/claude-plan`.
    public func deleteClaudePlan() async throws {
        _ = try await call("DELETE", "/v1/model-accounts/anthropic/claude-plan")
    }

    // MARK: - Secrets

    /// `GET /v1/secrets`: names only.
    public func secrets() async throws -> [SecretInfo] {
        let list: SecretList = try await typed("GET", "/v1/secrets")
        return list.secrets
    }

    /// `PUT /v1/secrets/{name}`.
    public func putSecret(name: String, value: Secret) async throws {
        _ = try await call("PUT", "/v1/secrets/\(Self.segment(name))", body: PutSecretRequest(value: value))
    }

    /// `DELETE /v1/secrets/{name}`.
    public func deleteSecret(name: String) async throws {
        _ = try await call("DELETE", "/v1/secrets/\(Self.segment(name))")
    }

    // MARK: - Other

    /// `GET /healthz` (no token).
    public func health() async throws -> Health {
        var request = URLRequest(url: ServerConfig.join(config.nanodeURL, "/healthz"))
        request.timeoutInterval = Self.timeout
        let (data, response) = try await send(request)
        guard (200..<300).contains(response.statusCode) else { throw Self.error(response, data) }
        return try decode(Health.self, data, "GET /healthz")
    }

    /// The bytes behind a signed URL and their `Content-Type`. The URL is
    /// its own credential: no `Authorization` header is sent, and the URL is
    /// in no error.
    public func download(_ url: Secret) async throws -> (data: Data, mime: String?) {
        guard let target = URL(string: url.value) else {
            throw APIError(status: 0, code: .invalidRequest, message: "The signed URL does not parse.")
        }
        var request = URLRequest(url: target)
        request.timeoutInterval = 120
        let (data, response) = try await send(request, followRedirects: true)
        guard (200..<300).contains(response.statusCode) else {
            throw APIError(
                status: response.statusCode, code: "download_failed", message: "The storage refused the URL.")
        }
        return (data, response.value(forHTTPHeaderField: "Content-Type"))
    }

    /// The bytes behind a signed URL, written to `destination`, and their
    /// `Content-Type`. As ``download(_:)``: no `Authorization` header,
    /// redirects followed, the URL in no error. The body goes to a temporary
    /// file first (never whole in memory); only when it came whole and is
    /// within `maxBytes` (else `payload_too_large`) does it replace
    /// `destination`, in one step, protected "complete until first user
    /// authentication" on iOS. A failure or a cancellation leaves
    /// `destination` as it was, and no partial file there.
    public func download(_ url: Secret, to destination: URL, maxBytes: Int64? = nil) async throws
        -> (bytes: Int64, mime: String?)
    {
        guard let target = URL(string: url.value) else {
            throw APIError(status: 0, code: .invalidRequest, message: "The signed URL does not parse.")
        }
        var request = URLRequest(url: target)
        request.timeoutInterval = 120
        let fm = FileManager.default
        let temporary: URL
        let response: HTTPURLResponse
        do {
            (temporary, response) = try await http.download(request, followRedirects: true)
        } catch {
            throw APIError.network(error)
        }
        defer { try? fm.removeItem(at: temporary) }
        guard (200..<300).contains(response.statusCode) else {
            throw APIError(
                status: response.statusCode, code: "download_failed", message: "The storage refused the URL.")
        }
        let size = ((try? fm.attributesOfItem(atPath: temporary.path))?[.size] as? NSNumber)?.int64Value ?? 0
        if let maxBytes, response.expectedContentLength > maxBytes || size > maxBytes {
            throw APIError(
                status: 0, code: .payloadTooLarge, message: "The download is larger than \(maxBytes) bytes.")
        }
        do {
            try Task.checkCancellation()
        } catch {
            throw APIError.network(error)
        }
        // Beside the destination (same volume), protected, then into place.
        let staged = destination.deletingLastPathComponent()
            .appendingPathComponent(".\(destination.lastPathComponent).\(UUID().uuidString).partial")
        do {
            try fm.moveItem(at: temporary, to: staged)
            #if os(iOS)
                try fm.setAttributes(
                    [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication], ofItemAtPath: staged.path)
            #endif
            if fm.fileExists(atPath: destination.path) {
                _ = try fm.replaceItemAt(destination, withItemAt: staged)
            } else {
                try fm.moveItem(at: staged, to: destination)
            }
        } catch {
            try? fm.removeItem(at: staged)
            throw APIError(status: 0, code: .clientStore, message: "Cannot put the download in place.")
        }
        return (size, response.value(forHTTPHeaderField: "Content-Type"))
    }

    // MARK: - The call

    private func typed<T: Decodable>(
        _ method: String, _ path: String, query: [URLQueryItem] = [], timeout: TimeInterval = APIClient.timeout
    ) async throws -> T {
        let (_, data) = try await call(method, path, query: query, bodyData: nil, timeout: timeout)
        return try decode(T.self, data, "\(method) \(Self.template(path))")
    }

    private func typed<T: Decodable, B: Encodable>(
        _ method: String, _ path: String, query: [URLQueryItem] = [], body: B
    ) async throws -> T {
        let (_, data) = try await call(method, path, query: query, body: body)
        return try decode(T.self, data, "\(method) \(Self.template(path))")
    }

    private func call<B: Encodable>(_ method: String, _ path: String, query: [URLQueryItem] = [], body: B)
        async throws -> (Int, Data)
    {
        let data: Data
        do {
            data = try NanodeJSON.encode(body)
        } catch {
            throw APIError(status: 0, code: .invalidRequest, message: "The request does not encode.")
        }
        return try await call(method, path, query: query, bodyData: data, timeout: Self.timeout)
    }

    func call(
        _ method: String, _ path: String, query: [URLQueryItem] = [], bodyData: Data? = nil,
        timeout: TimeInterval = APIClient.timeout
    ) async throws -> (Int, Data) {
        guard var parts = URLComponents(url: ServerConfig.join(config.nanodeURL, path), resolvingAgainstBaseURL: false)
        else { throw APIError(status: 0, code: .invalidRequest, message: "Bad server address.") }
        if !query.isEmpty { parts.queryItems = query }
        guard let url = parts.url else {
            throw APIError(status: 0, code: .invalidRequest, message: "Bad server address.")
        }
        var refreshed = false
        var attempt = 0
        while true {
            attempt += 1
            let token: Secret
            do {
                token = try await auth.accessToken()
            } catch {
                throw Self.authError(error)
            }
            var request = URLRequest(url: url)
            request.httpMethod = method
            request.timeoutInterval = timeout
            request.setValue("Bearer \(token.value)", forHTTPHeaderField: "Authorization")
            request.setValue("application/json", forHTTPHeaderField: "Accept")
            if let bodyData {
                request.httpBody = bodyData
                request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            }
            let (data, response) = try await send(request)
            let status = response.statusCode
            if status == 401 && !refreshed {
                refreshed = true
                do {
                    try await auth.forceRefresh(replacing: token)
                } catch {
                    throw Self.authError(error)
                }
                continue
            }
            if (200..<300).contains(status) { return (status, data) }
            let error = Self.error(response, data)
            if status == 429 && attempt < Self.attempts {
                let wait = min(error.retryAfter ?? .seconds(1), Self.maxRetryAfter)
                do {
                    try await clock.sleep(for: wait)
                } catch {
                    throw APIError.network(error)
                }
                continue
            }
            if status == 401 {
                // Refused again with a token just refreshed: sign in again.
                await auth.end(.signInAgain)
            } else if error.code == .accountDeleting {
                await auth.end(.accountDeleting)
            } else if error.code == .notAllowed {
                await auth.end(.notAllowed)
            }
            throw error
        }
    }

    private func send(_ request: URLRequest, followRedirects: Bool = false) async throws -> (Data, HTTPURLResponse) {
        do {
            return try await http.send(request, followRedirects: followRedirects)
        } catch {
            throw APIError.network(error)
        }
    }

    static func error(_ response: HTTPURLResponse, _ data: Data) -> APIError {
        let retryAfter = response.value(forHTTPHeaderField: "Retry-After")
            .flatMap { Int64($0.trimmingCharacters(in: .whitespaces)) }
            .map { Duration.seconds(max(0, $0)) }
        if let body = try? NanodeJSON.decode(ErrorResponse.self, from: data) {
            return APIError(
                status: response.statusCode, code: body.error.code, message: body.error.message, retryAfter: retryAfter)
        }
        return APIError(
            status: response.statusCode, code: ErrorCode(rawValue: "http_\(response.statusCode)"),
            message: "The control plane answered HTTP \(response.statusCode).", retryAfter: retryAfter)
    }

    static func authError(_ error: any Error) -> APIError {
        switch error {
        case let e as APIError: return e
        case AuthError.network(let detail): return APIError(status: 0, code: .clientNetwork, message: detail)
        case AuthError.notSignedIn, AuthError.sessionEnded: return .signedOut
        case let e as AuthError: return APIError(status: 0, code: .clientSignedOut, message: e.description)
        default: return APIError.network(error)
        }
    }

    private func decode<T: Decodable>(_ type: T.Type, _ data: Data, _ what: String) throws -> T {
        do {
            return try NanodeJSON.decode(T.self, from: data)
        } catch {
            throw APIError.decoding(what)
        }
    }

    /// A path with its ids replaced, for error messages.
    static func template(_ path: String) -> String {
        path.split(separator: "/", omittingEmptySubsequences: false)
            .map { UUIDString(String($0)) != nil ? "{id}" : String($0) }
            .joined(separator: "/")
    }

    /// One path segment, percent-encoded.
    static func segment(_ s: String) -> String {
        var allowed = CharacterSet.urlPathAllowed
        allowed.remove(charactersIn: "/?#%")
        return s.addingPercentEncoding(withAllowedCharacters: allowed) ?? s
    }

    // MARK: - Account cache

    private func cache(_ key: String, _ value: some Encodable) {
        guard let store = store.withLock({ $0 }) else { return }
        try? store.setAccount(key, value)
    }

    private func cached<T: Decodable>(_ key: String) -> T? {
        guard let store = store.withLock({ $0 }) else { return nil }
        return try? store.account(key)
    }
}
