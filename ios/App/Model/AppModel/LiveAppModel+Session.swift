import Foundation
import NanodeClient
import NanodeProto

// The session: signing in and out, what comes with it, and how it ends.

extension LiveAppModel {
    func bootstrap(server: ServerAddresses) async {
        guard let config = Self.clientConfig(server) else {
            fallToSignIn()
            return
        }
        do {
            let nano = try NanodeSession.make(config: config)
            self.nano = nano
            if let restored = try await nano.restore() {
                await start(restored, server: server)
                return
            }
            #if DEBUG
            // Launch arguments for the simulator: -devEmail … -devPassword …
            if let email = defaults.string(forKey: "devEmail"), let password = defaults.string(forKey: "devPassword") {
                try await signIn(email: email, password: password, server: server)
                return
            }
            #endif
        } catch {
            show(Self.message(error))
        }
        fallToSignIn()
    }

    func signIn(email: String, password: String, server: ServerAddresses) async throws {
        guard let config = Self.clientConfig(server) else {
            throw ShownError("Check the server's addresses and key.")
        }
        do {
            let nano = try NanodeSession.make(config: config)
            let signedIn = try await nano.signIn(email: email, password: password)
            self.nano = nano
            Self.store(server, in: defaults)
            defaults.set(email, forKey: Keys.email)
            await start(signedIn, server: server)
        } catch {
            throw ShownError(Self.message(error))
        }
    }

    func start(_ signedIn: NanodeSession.SignedIn, server: ServerAddresses) async {
        self.signedIn = signedIn
        email = signedIn.user.email
        let serverURL = server.controlPlaneURL.trimmingCharacters(in: .whitespaces)
        let key = "sidebar.pins.\(signedIn.user.userID.rawValue).\(serverURL)"
        pinsKey = key
        sidebar.pinnedIDs = defaults.stringArray(forKey: key) ?? []
        defaults.set(true, forKey: Keys.signedIn)
        defaults.set(email, forKey: Keys.email)
        account.attach(api: nano?.api, email: email, server: server.controlPlaneURL, version: Self.version)

        machine.attach(api: nano?.api)
        if let nano { activity.attach(api: nano.api, deviceID: nano.deviceID, environment: Self.apnsEnvironment) }
        ArtifactOpener.sweepExpired()
        let engine = signedIn.engine
        terminals.attach(engine: engine)
        taskWatcher.attach(engine: engine)
        let updates = engine.updates
        updatesTask?.cancel()
        updatesTask = Task { [weak self] in
            for await update in updates {
                guard let self, !Task.isCancelled else { return }
                self.apply(update)
            }
        }
        threads = await engine.currentThreads()
        session = .signedIn
        rebuildLists()
        // Back where the user was: the thread that was on screen when the
        // app last ran, once the list shows it is still theirs.
        restoreThread = defaults.string(forKey: Keys.lastThread)
        if let link = askedFor {
            askedFor = nil
            restoreThread = nil
            open(link)
        }
        restoreLastThread()
        await engine.setForeground(foreground)
        await engine.start()
        Task { await self.account.refresh() }
        // Every launch and sign-in sends the token again (when permission
        // was given before; otherwise it is asked at the first send).
        registeredToken = nil
        push.registerIfAuthorized()
        registerDevice()
        #if DEBUG
        startDebugThread()
        #endif
    }

    #if DEBUG
    /// For the exit tests: `-devNewThread <text> [-devRepo owner/name]`
    /// starts one thread at launch, as a tap on send would. The text may
    /// hold a script for the fake model, which has line breaks the
    /// composer's field cannot take.
    private func startDebugThread() {
        let arguments = ProcessInfo.processInfo.arguments
        func value(_ name: String) -> String? {
            arguments.firstIndex(of: name).flatMap { arguments.indices.contains($0 + 1) ? arguments[$0 + 1] : nil }
        }
        guard let text = value("-devNewThread"), !text.isEmpty else { return }
        let parts = (value("-devRepo") ?? "").split(separator: "/").map(String.init)
        let repo = parts.count == 2 ? RepoChoice(owner: parts[0], name: parts[1], defaultBranch: "") : nil
        createThread(repo: repo, branch: nil, modelID: nil, effort: nil, text: text)
    }
    #endif

    func signOut() {
        let nano = nano, signedIn = signedIn
        // Control goes back to the agent before the session ends; the
        // device is deleted by `NanodeSession.signOut` before the token is.
        let handBack = machine.leave()
        tearDown()
        fallToSignIn()
        if let nano, let signedIn {
            Task {
                // Wait for the hand-back, but not past five seconds.
                if let handBack { await Self.wait(for: handBack, atMost: .seconds(5)) }
                await nano.signOut(signedIn)
            }
        }
    }

    func sessionEnded(_ reason: SessionEndReason) {
        // Deleting the account ends the session; `deleteAccount` finishes.
        if deletingAccount { return }
        guard signedIn != nil else { return }
        let nano = nano, signedIn = signedIn
        let server = Self.storedServer(defaults)
        tearDown(removingAccount: reason == .accountDeleting)
        if let nano, let signedIn { Task { await nano.sessionEnded(signedIn, reason: reason) } }
        switch reason {
        case .notAllowed:
            session = .notAllowed(email: email, server: server.controlPlaneURL)
        case .accountDeleting:
            fallToSignIn()
            show("This account was deleted")
        case .signInAgain:
            fallToSignIn()
            show("Sign in again to continue")
        case .signedOut:
            fallToSignIn()
        }
    }

    private func tearDown(removingAccount: Bool = false) {
        machine.attach(api: nil)
        activity.detach()
        terminals.attach(engine: nil)
        terminals.update(threadID: nil, terminals: nil, thread: nil)
        taskWatcher.attach(engine: nil)
        scheduleRedraw(at: nil)
        awaited = nil
        artifacts.close()
        thumbnails.forget()
        ArtifactOpener.wipeCache()
        registeredToken = nil
        updatesTask?.cancel()
        updatesTask = nil
        signedIn = nil
        threads = []
        open = nil
        needsDecision = []
        account.attach(api: nil, email: email, server: Self.storedServer(defaults).controlPlaneURL, version: Self.version)
        thread = nil
        defaults.set(false, forKey: Keys.signedIn)
        defaults.removeObject(forKey: Keys.lastThread)
        sidebar.rows = []
        sidebar.selectedID = nil
        if removingAccount, let pinsKey { defaults.removeObject(forKey: pinsKey) }
        pinsKey = nil
        sidebar.pinnedIDs = []
    }

    private func fallToSignIn() {
        defaults.set(false, forKey: Keys.signedIn)
        session = .signedOut(SignInState(
            server: Self.storedServer(defaults), lastEmail: defaults.string(forKey: Keys.email)))
    }

    // MARK: The account

    /// Nil when changed. The old password is checked by signing in with it
    /// (`AuthSession.changePassword`), so a wrong one changes nothing.
    func changePassword(from old: String, to new: String) async -> String? {
        guard let nano else { return "Not signed in." }
        if new.count < 8 { return "Use at least 8 characters." }
        if new == old { return "The new password is the same as the current one." }
        do {
            try await nano.auth.changePassword(from: old, to: new)
            show("Your password is changed")
            return nil
        } catch AuthError.rejected(let status, let message) where status == 400 && message.lowercased().contains("invalid") {
            return "The current password is wrong."
        } catch {
            return Self.message(error)
        }
    }

    /// `DELETE /v1/me` with a token refreshed just before (once more on
    /// 403 `recent_sign_in_required`), then signed out here. The devices
    /// are gone with the account: no device call follows.
    func deleteAccount() async -> String? {
        guard let nano, let signedIn else { return "Not signed in." }
        deletingAccount = true
        defer { deletingAccount = false }
        do {
            do {
                try await nano.deleteAccount(signedIn)
            } catch let error as APIError where error.code == .recentSignInRequired {
                try await nano.deleteAccount(signedIn)
            }
        } catch let error as APIError where error.code == .accountDeleting {
            // Already being deleted (another device): the same end. The
            // client has ended the auth session; the engine stops and the
            // store is wiped here, as `deleteAccount` does on success.
            await nano.sessionEnded(signedIn, reason: .accountDeleting)
        } catch {
            return Self.message(error)
        }
        _ = machine.leave()
        tearDown(removingAccount: true)
        fallToSignIn()
        show("Your account is being deleted")
        return nil
    }

    // MARK: Push

    /// `PUT /v1/devices/{device_id}` with the token, once per session and
    /// token. A refusal is not shown.
    func registerDevice() {
        guard let token = push.token, token != registeredToken, signedIn != nil,
              let nano else { return }
        registeredToken = token
        let body = RegisterDeviceRequest(
            apnsToken: Secret(token), environment: Self.apnsEnvironment,
            bundleID: Bundle.main.bundleIdentifier ?? "dev.nanode.app")
        Task {
            do { try await nano.api.putDevice(nano.deviceID, body) } catch {
                if self.registeredToken == token { self.registeredToken = nil }
            }
        }
    }

    private static var apnsEnvironment: APNSEnvironment {
        #if DEBUG
        .sandbox
        #else
        .production
        #endif
    }

    // MARK: Where the server's addresses are kept

    /// Not secrets: the addresses and Supabase's publishable key. A launch
    /// argument (`-nanodeURL …`) wins over what was saved, which wins over
    /// the build's defaults (`Config/Local.xcconfig`).
    enum Keys {
        static let nanodeURL = "nanodeURL"
        static let supabaseURL = "supabaseURL"
        static let publishableKey = "publishableKey"
        static let email = "lastEmail"
        static let signedIn = "signedIn"
        static let lastThread = "lastThread"
    }

    static func storedServer(_ defaults: UserDefaults) -> ServerAddresses {
        let info = Bundle.main.infoDictionary
        func value(_ key: String, _ plist: String) -> String {
            if let saved = defaults.string(forKey: key), !saved.isEmpty { return saved }
            return (info?[plist] as? String) ?? ""
        }
        return ServerAddresses(
            controlPlaneURL: value(Keys.nanodeURL, "NanodeDefaultURL"),
            supabaseURL: value(Keys.supabaseURL, "NanodeDefaultSupabaseURL"),
            publishableKey: value(Keys.publishableKey, "NanodeDefaultPublishableKey"))
    }

    private static func store(_ server: ServerAddresses, in defaults: UserDefaults) {
        defaults.set(server.controlPlaneURL.trimmingCharacters(in: .whitespaces), forKey: Keys.nanodeURL)
        defaults.set(server.supabaseURL.trimmingCharacters(in: .whitespaces), forKey: Keys.supabaseURL)
        defaults.set(server.publishableKey.trimmingCharacters(in: .whitespaces), forKey: Keys.publishableKey)
    }

    private static func clientConfig(_ server: ServerAddresses) -> NanodeClient.ServerConfig? {
        guard server.isComplete,
              let nanode = URL(string: server.controlPlaneURL.trimmingCharacters(in: .whitespaces)),
              let supabase = URL(string: server.supabaseURL.trimmingCharacters(in: .whitespaces)) else { return nil }
        return NanodeClient.ServerConfig(
            nanodeURL: nanode, supabaseURL: supabase,
            publishableKey: server.publishableKey.trimmingCharacters(in: .whitespaces))
    }

    static var version: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "0"
        let build = info?["CFBundleVersion"] as? String ?? "0"
        return "\(short) (\(build))"
    }
}

extension LiveAppModel {
    /// Waits for `task`, or for `limit`, whichever comes first.
    static func wait(for task: Task<Void, Never>, atMost limit: Duration) async {
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            let once = Once()
            Task { await task.value; once.run { done.resume() } }
            Task { try? await Task.sleep(for: limit); once.run { done.resume() } }
        }
    }

    private final class Once {
        private var ran = false
        func run(_ body: () -> Void) {
            guard !ran else { return }
            ran = true
            body()
        }
    }
}
