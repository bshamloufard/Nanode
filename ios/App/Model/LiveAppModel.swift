import Foundation
import NanodeClient
import NanodeProto
import NanodeSync
import Observation

/// The real model: NanodeKit's engine mapped onto the screens' view state.
///
/// It owns no protocol logic. The engine decides what is applied and
/// stored; this class keeps what the engine emitted for the thread on
/// screen and redraws the view state from it.
@Observable
final class LiveAppModel: AppModel {
    var session: SessionState
    var sidebar: SidebarState
    var newThread: NewThreadState
    var thread: ThreadScreenState?
    var settings: SettingsState
    var toast: ToastState?
    var machineView: MachineViewState = .idle
    var terminal: TerminalPanelState = .idle
    var artifactViewer: ArtifactViewerState?

    // MARK: What the engine gave us

    @ObservationIgnored private var nano: NanodeSession?
    @ObservationIgnored private var signedIn: NanodeSession.SignedIn?
    @ObservationIgnored private var updatesTask: Task<Void, Never>?
    @ObservationIgnored private var threads: [NanodeThread] = []
    @ObservationIgnored private var connection: ConnectionState = .connecting
    @ObservationIgnored private var open: OpenThread?
    /// Threads known, from their own log on this device, to have an
    /// approval waiting.
    @ObservationIgnored private var needsDecision: Set<String> = []
    /// `me`, its settings, usage, GitHub and secrets (phase D).
    @ObservationIgnored private let account: AccountController
    /// Set while `DELETE /v1/me` runs: the session's end is ours to handle.
    @ObservationIgnored private var deletingAccount = false
    @ObservationIgnored private var email = ""
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var pinsKey: String?
    @ObservationIgnored private var foreground = true
    /// The thread to reopen at launch, until the list has it or the user
    /// goes somewhere else.
    @ObservationIgnored private var restoreThread: String?
    /// The machine panel's live view and control (phase C).
    @ObservationIgnored private let machine = MachineController()
    /// Stored artifacts opened from their cards.
    @ObservationIgnored private let artifacts = ArtifactOpener()
    /// The open thread's screenshot and recording thumbnails.
    @ObservationIgnored private let thumbnails = ArtifactThumbnails()
    @ObservationIgnored private let push = PushCoordinator.shared
    /// The thread's terminal (phase D).
    @ObservationIgnored private let terminals = TerminalController()
    /// What a push's tap or the Live Activity asked for before the session
    /// was running.
    @ObservationIgnored private var askedFor: LiveLink?
    /// The same, for a thread the list did not hold yet.
    @ObservationIgnored private var awaited: LiveLink?
    @ObservationIgnored private let activity = LiveActivityController.shared
    /// The token last sent with `PUT /v1/devices/{id}` in this session.
    @ObservationIgnored private var registeredToken: String?
    /// What `GET /v1/models` lists: the new-thread page's and the thread
    /// composer's model chips.
    @ObservationIgnored private var models: [ModelChoice] = []
    /// Model changes go out one at a time, in the order they were picked.
    @ObservationIgnored private var modelTask: Task<Void, Never>?
    @ObservationIgnored private var modelRequests = 0
    /// Samples the open thread's running tasks while they are on screen.
    @ObservationIgnored private let taskWatcher = TaskWatcher()
    /// One redraw set for when the thread screen changes by the clock alone
    /// (``ThreadMapper/nextChange(_:now:)``), and when.
    @ObservationIgnored private var timedRedraw: (at: Date, task: Task<Void, Never>)?

    private struct OpenThread {
        var id: UUIDString
        var timeline = ThreadTimeline()
        var streaming: [String: [DeltaKind: String]] = [:]
        var outbox: [OutboxRow] = []
        var desktop: DesktopState?
        var hasOlder = false
        var isLoadingOlder = false
        var loaded = false
        /// The approvals decided here that the log does not hold yet.
        var answered: [String: Bool] = [:]
        var expiredArtifacts: Set<String> = []
        /// What had changed as each turn ended, by turn end. Empty: asked
        /// for, and none came.
        var changes: [String: [RepoDiffState]] = [:]
        /// The model last picked here, and which request carries it.
        var modelChange: ModelChange?
        var modelRequest = 0
        /// Its background tasks, as the engine holds them.
        var tasks: [BackgroundTask] = []
        /// What the link that opened it is for, until the screen has done it.
        var arrival: LiveLink.Place?
    }

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        let server = Self.storedServer(defaults)
        let lastEmail = defaults.string(forKey: Keys.email)
        email = lastEmail ?? ""
        // Open on what is stored: a device that was signed in shows its
        // threads at once and corrects itself if the session is gone.
        session = defaults.bool(forKey: Keys.signedIn) && server.isComplete
            ? .signedIn : .signedOut(SignInState(server: server, lastEmail: lastEmail))
        sidebar = SidebarState(rows: [], selectedID: nil, accountName: lastEmail ?? "", spendText: "",
                               budgetFraction: nil, connection: .connecting)
        newThread = NewThreadState(repos: [], models: [], defaultModelID: nil, recent: [],
                                   connection: .connecting, githubLinked: false, isLoadingRepos: false)
        settings = SettingsState(email: lastEmail ?? "", server: server.controlPlaneURL, version: Self.version)
        account = AccountController(email: lastEmail ?? "", server: server.controlPlaneURL, version: Self.version)
        account.onChange = { [weak self] state in
            guard let self else { return }
            // The machine sheet says when a paused machine shuts down.
            let shutDownChanged = state.values?.warmToColdSecs != self.settings.values?.warmToColdSecs
            self.settings = state
            if shutDownChanged, self.open != nil { self.redrawThread() }
        }
        account.onListsChanged = { [weak self] in self?.rebuildLists() }
        account.onMessage = { [weak self] text in self?.show(text) }
        account.onAccountGone = { [weak self] in self?.sessionEnded(.accountDeleting) }
        machine.onChange = { [weak self] state in self?.machineView = state }
        terminals.onChange = { [weak self] state in self?.terminal = state }
        machine.onMessage = { [weak self] text in self?.show(text) }
        artifacts.onChange = { [weak self] state in self?.artifactViewer = state }
        taskWatcher.onChange = { [weak self] threadID, _ in
            guard let self, self.open?.id == threadID else { return }
            self.redrawThread()
        }
        thumbnails.onChange = { [weak self] threadID in
            guard let self, self.open?.id == threadID else { return }
            self.redrawThread()
        }
        artifacts.onExpired = { [weak self] id in
            self?.open?.expiredArtifacts.insert(id)
            self?.redrawThread()
        }
        push.onToken = { [weak self] _ in self?.registerDevice() }
        push.visibleThreadID = { [weak self] in
            guard let self, self.foreground else { return nil }
            return self.open?.id.rawValue
        }
        push.onOpen = { [weak self] target in self?.open(LiveLink(threadID: target.threadID)) }
        Task { await self.bootstrap(server: server) }
    }

    // MARK: Actions

    var appActions: AppActions {
        AppActions(
            selectThread: { [weak self] id in self?.select(id) },
            newThread: { [weak self] in self?.showNewThread() },
            createThread: { [weak self] repo, branch, modelID, effort, text in
                self?.createThread(repo: repo, branch: branch, modelID: modelID, effort: effort, text: text)
            },
            setPinned: { [weak self] id, pinned in self?.setPinned(id, pinned) },
            archive: { [weak self] id in self?.archive(id) },
            delete: { [weak self] id in self?.delete(id) },
            signIn: { [weak self] email, password, server in
                try await self?.signIn(email: email, password: password, server: server)
            },
            signOut: { [weak self] in self?.signOut() },
            openSettings: { [weak self] in self?.account.sheetOpened() }
        )
    }

    var threadActions: ThreadActions {
        ThreadActions(
            send: { [weak self] text, mode in self?.send(text, mode: mode) },
            abort: { [weak self] in self?.abort() },
            pause: { [weak self] in await self?.pause() ?? false },
            decide: { [weak self] approvalID, approve in self?.decide(approvalID, approve: approve) },
            openArtifact: { [weak self] id in self?.openArtifact(id) },
            loadOlder: { [weak self] in self?.loadOlder() },
            markRead: { [weak self] in self?.markRead() },
            loadChanges: { [weak self] id in self?.loadChanges(after: id) },
            openTerminal: { [weak self] id in self?.terminals.select(id) },
            changeModel: { [weak self] id, effort in self?.changeModel(id, effort: effort) },
            // A thread this one started, or the one that started it: as a
            // tap on its row in the thread list.
            openThread: { [weak self] id in self?.select(id) },
            arrived: { [weak self] in
                self?.open?.arrival = nil
                self?.redrawThread()
            }
        )
    }

    var terminalActions: TerminalActions {
        var actions = terminals.actions
        actions.wake = { [weak self] in self?.wakeMachine() }
        return actions
    }
    var terminalPipe: TerminalPipe { terminals.pipe }

    var settingsActions: SettingsActions {
        let account = account
        return SettingsActions(
            change: { change in account.change(change) },
            refreshUsage: { account.refreshUsage() },
            requestNotifications: { account.requestNotifications() },
            refreshNotifications: { account.refreshNotifications() },
            github: GitHubActions(
                refresh: { account.refreshRepos() },
                link: { target in account.linker.start(target) },
                submitCode: { code in account.linker.submit(pasted: code) },
                cancelLink: { account.linker.cancel() },
                unlink: { account.unlink() }
            ),
            secrets: SecretsActions(
                load: { account.loadSecrets() },
                save: { name, value in await account.saveSecret(name: name, value: value) },
                delete: { name in account.deleteSecret(name) }
            ),
            modelAccounts: ModelAccountActions(
                load: { account.loadModelAccounts() },
                saveKey: { provider, key in await account.saveKey(provider: provider, key: key) },
                signInWithChatGPT: { account.chatgpt.start() },
                cancelChatGPT: { account.chatgpt.cancel() },
                removeKey: { provider in account.removeKey(provider) },
                removePlan: { provider in account.removePlan(provider) },
                saveClaudePlan: { token in await account.saveClaudePlan(token: token) }
            ),
            changePassword: { [weak self] old, new in await self?.changePassword(from: old, to: new) },
            deleteAccount: { [weak self] in await self?.deleteAccount() }
        )
    }

    var taskActions: TaskActions {
        TaskActions(
            read: { [weak self] threadID, taskID, offset, limit in
                guard let self else { return .failure(.unavailable) }
                return await self.readTask(threadID, taskID: taskID, offset: offset, limit: limit)
            },
            stop: { [weak self] threadID, taskID in
                guard let self else { return .unavailable }
                return await self.stopTask(threadID, taskID: taskID)
            },
            watch: { [weak self] threadID, watching in self?.taskWatcher.watch(threadID, watching) }
        )
    }

    var workspaceActions: WorkspaceActions {
        WorkspaceActions(
            list: { [weak self] threadID, path in
                guard let self else { return .failure(.unavailable) }
                return await self.listWorkspace(threadID, path: path)
            },
            diff: { [weak self] threadID in
                guard let self else { return .failure(.unavailable) }
                return await self.readDiff(threadID)
            }
        )
    }

    /// An incoming `nanode://…` link: a place the Live Activity opens, or a
    /// GitHub link code for a linking this app started. Anything else does
    /// nothing.
    func handleIncomingURL(_ url: URL) {
        if let link = LiveLink(url) { return open(link) }
        guard signedIn != nil else { return }
        account.linker.incoming(url)
    }

    var machineActions: MachineActions {
        MachineActions(
            panelVisible: { [weak self] visible in self?.machine.setVisible(visible) },
            takeControl: { [weak self] in self?.machine.takeControl() },
            handBack: { [weak self] in self?.machine.handBack() },
            retry: { [weak self] in self?.machine.retry() },
            wake: { [weak self] in self?.wakeMachine() }
        )
    }

    var artifactActions: ArtifactViewerActions {
        ArtifactViewerActions(close: { [weak self] in self?.artifacts.close() })
    }

    /// The app moved between the foreground and the background.
    func setForeground(_ value: Bool) {
        guard value != foreground else { return }
        foreground = value
        // Going to the background hands control back and drops the page.
        machine.setForeground(value)
        terminals.setForeground(value)
        taskWatcher.setForeground(value)
        if value { activity.cameToForeground() }
        guard let engine = signedIn?.engine else { return }
        Task { await engine.setForeground(value) }
        if value { markRead() }
    }

    // MARK: Session

    private func bootstrap(server: ServerConfig) async {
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

    private func signIn(email: String, password: String, server: ServerConfig) async throws {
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

    private func start(_ signedIn: NanodeSession.SignedIn, server: ServerConfig) async {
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

    private func signOut() {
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

    private func sessionEnded(_ reason: SessionEndReason) {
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

    // MARK: Engine updates

    private func apply(_ update: EngineUpdate) {
        switch update {
        case .connection(let state):
            switch state {
            case .connected: connection = .live
            case .connecting: connection = .connecting
            case .waiting(let attempt, _): connection = attempt >= 3 ? .offline : .connecting
            case .idle, .replaced, .refused, .signedOut: connection = .offline
            }
            sidebar.connection = connection
            newThread.connection = connection
            terminals.setConnected(connection == .live)
            if thread != nil { redrawThread() }

        case .threads(let list):
            threads = list
            openAwaited()
            restoreLastThread()
            rebuildLists()
            if open != nil { redrawThread() }

        case .threadOpened(let snapshot):
            guard var current = open, current.id == snapshot.threadID else { return }
            current.timeline = ThreadTimeline(events: snapshot.events)
            current.streaming = [:]
            for text in snapshot.streaming { current.streaming[text.itemID, default: [:]][text.kind] = text.text }
            current.outbox = snapshot.outbox
            current.desktop = snapshot.desktop.map(Self.desktop)
            current.tasks = snapshot.tasks
            terminals.update(threadID: snapshot.threadID, terminals: snapshot.terminals,
                             thread: threads.first { $0.id == snapshot.threadID })
            current.hasOlder = snapshot.hasOlder
            current.isLoadingOlder = false
            current.loaded = true
            open = current
            noteDecisions()
            redrawThread()
            markRead()

        case .eventsAppended(let threadID, let events):
            guard var current = open, current.id == threadID else { return }
            for event in events {
                current.timeline.apply(event)
                if case .itemCompleted(let item) = event.body { current.streaming[item.id] = nil }
            }
            open = current
            noteDecisions()
            redrawThread()
            markRead()

        case .eventsPrepended(let threadID, let events, let hasOlder):
            guard var current = open, current.id == threadID else { return }
            current.timeline.prepend(events)
            current.hasOlder = hasOlder
            current.isLoadingOlder = false
            open = current
            noteDecisions()
            redrawThread()

        case .olderEventsFailed:
            break

        case .streaming(let threadID, let text):
            guard open?.id == threadID else { return }
            open?.streaming[text.itemID, default: [:]][text.kind] = text.text
            redrawThread()

        case .streamingTexts(let threadID, let texts):
            guard open?.id == threadID else { return }
            for text in texts { open?.streaming[text.itemID, default: [:]][text.kind] = text.text }
            redrawThread()

        case .outbox(let threadID, let rows):
            guard open?.id == threadID else { return }
            open?.outbox = rows
            redrawThread()

        case .live(let threadID, let list, let desktop, let tasks):
            guard open?.id == threadID else { return }
            terminals.update(threadID: threadID, terminals: list,
                             thread: threads.first { $0.id == threadID })
            open?.desktop = desktop.map(Self.desktop)
            open?.tasks = tasks
            redrawThread()

        case .threadRemoved(let threadID):
            needsDecision.remove(threadID.rawValue)
            ArtifactOpener.removeCache(thread: threadID.rawValue)
            if open?.id == threadID { showNewThread() }

        case .sessionEnded(let reason):
            sessionEnded(reason)

        case .failure(_, let error):
            // A lost network is the connection pill's to say, not a toast's.
            if !error.isNetwork { show(error.message.isEmpty ? error.code.rawValue : error.message) }
        }
    }

    // MARK: Threads

    private func restoreLastThread() {
        guard let last = restoreThread, open == nil else {
            if open != nil { restoreThread = nil }
            return
        }
        guard threads.contains(where: { $0.id.rawValue == last }) else { return }
        restoreThread = nil
        select(last)
    }

    private func select(_ id: String) {
        guard let threadID = UUIDString(id), let engine = signedIn?.engine else { return }
        restoreThread = nil
        if open?.id == threadID { return }
        let previous = open?.id
        open = OpenThread(id: threadID)
        sidebar.selectedID = id
        defaults.set(id, forKey: Keys.lastThread)
        redrawThread()
        Task {
            if let previous { await engine.close(previous) }
            await engine.open(threadID)
            await engine.setVisibleThread(threadID)
        }
    }

    private func showNewThread() {
        restoreThread = nil
        let previous = open?.id
        open = nil
        sidebar.selectedID = nil
        thread = nil
        defaults.removeObject(forKey: Keys.lastThread)
        guard let engine = signedIn?.engine else { return }
        Task {
            if let previous { await engine.close(previous) }
            await engine.setVisibleThread(nil)
        }
        if account.repos == nil { Task { await self.account.refresh() } }
    }

    private func createThread(repo: RepoChoice?, branch: String?, modelID: String?, effort: String?, text: String) {
        guard let engine = signedIn?.engine else { return }
        let id = UUIDString.random()
        let ref = repo.map { choice in
            let base = branch?.trimmingCharacters(in: .whitespaces)
            return RepoRef(owner: choice.owner, name: choice.name,
                           baseBranch: (base?.isEmpty ?? true) || base == choice.defaultBranch ? nil : base)
        }
        restoreThread = nil
        push.requestPermissionIfNeeded()
        activity.began(id, title: text)
        let previous = open?.id
        open = OpenThread(id: id)
        sidebar.selectedID = id.rawValue
        defaults.set(id.rawValue, forKey: Keys.lastThread)
        redrawThread()
        Task {
            if let previous { await engine.close(previous) }
            _ = await engine.createThread(id: id, repo: ref, model: modelID, effort: effort, title: nil, message: text)
            await engine.open(id)
            await engine.setVisibleThread(id)
        }
    }

    private func setPinned(_ id: String, _ pinned: Bool) {
        guard let pinsKey, sidebar.pinnedIDs.contains(id) != pinned else { return }
        sidebar.setPinned(id, pinned)
        defaults.set(sidebar.pinnedIDs, forKey: pinsKey)
    }

    private func archive(_ id: String) {
        guard let threadID = UUIDString(id), let engine = signedIn?.engine else { return }
        if open?.id == threadID { showNewThread() }
        Task {
            do {
                try await engine.archive(threadID)
                if signedIn?.engine === engine { setPinned(id, false) }
            } catch { self.show(Self.message(error)) }
        }
    }

    private func delete(_ id: String) {
        guard let threadID = UUIDString(id), let engine = signedIn?.engine else { return }
        if open?.id == threadID { showNewThread() }
        Task {
            do {
                try await engine.delete(threadID)
                if signedIn?.engine === engine { setPinned(id, false) }
            } catch { self.show(Self.message(error)) }
        }
    }

    // MARK: The open thread

    private func send(_ text: String, mode: SendMode) {
        guard let current = open, let engine = signedIn?.engine else { return }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        let turnOpen = thread?.turnOpen ?? false
        let wire: MessageMode? = turnOpen ? (mode == .steer ? .steer : .queue) : nil
        push.requestPermissionIfNeeded()
        activity.began(current.id, title: thread?.title ?? "")
        Task { _ = await engine.send(threadID: current.id, text: trimmed, mode: wire) }
    }

    private func abort() {
        guard let current = open, let engine = signedIn?.engine else { return }
        Task {
            do { try await engine.abort(current.id) } catch { self.show(Self.message(error)) }
        }
    }

    /// `POST …/pause`; the patches that follow move the sheet to Pausing,
    /// then Paused. A refusal (409 `turn_open`) is said in a toast.
    private func pause() async -> Bool {
        guard let current = open, let engine = signedIn?.engine else { return false }
        do {
            try await engine.pause(current.id)
            return true
        } catch {
            show(Self.message(error))
            return false
        }
    }

    /// `POST …/wake`, only from the user's tap on the asleep screen or
    /// terminal: both say the machine is starting at once, and the thread's
    /// states follow. A refusal is said in a toast.
    private func wakeMachine() {
        guard let current = open, let engine = signedIn?.engine else { return }
        machine.setWakeAsked(true)
        terminals.setWakeAsked(true)
        Task {
            do {
                try await engine.wake(current.id)
            } catch {
                guard self.open?.id == current.id else { return }
                self.machine.setWakeAsked(false)
                self.terminals.setWakeAsked(false)
                self.show(Self.message(error))
            }
        }
    }

    /// Only ever called from a tap on the approval's own card or sheet.
    private func decide(_ approvalID: String, approve: Bool) {
        guard let current = open, let approval = UUIDString(approvalID), let engine = signedIn?.engine else { return }
        open?.answered[approvalID] = approve
        redrawThread()
        Task {
            do {
                try await engine.decide(
                    threadID: current.id, approvalID: approval, decision: approve ? .approved : .denied)
            } catch {
                if self.open?.id == current.id {
                    self.open?.answered[approvalID] = nil
                    self.redrawThread()
                }
                self.show(Self.message(error))
            }
        }
    }

    /// `PATCH …` with the model and effort. The pick shows at once, until
    /// the thread holds the answer; a refusal is said in a toast and the
    /// thread's own value shows again.
    private func changeModel(_ modelID: String, effort: String?) {
        guard let current = open, let engine = signedIn?.engine else { return }
        modelRequests += 1
        let request = modelRequests
        open?.modelChange = ModelChange(model: modelID, effort: effort)
        open?.modelRequest = request
        redrawThread()
        let previous = modelTask
        modelTask = Task {
            await previous?.value
            let answered: NanodeThread?
            do {
                answered = try await engine.changeModel(current.id, model: modelID, effort: effort)
            } catch {
                answered = nil
                self.show(Self.message(error))
            }
            // A later pick is still on its way: it shows until its own answer.
            guard self.open?.id == current.id, self.open?.modelRequest == request else { return }
            if let answered {
                self.open?.modelChange?.answeredRev = answered.rev
            } else {
                self.open?.modelChange = nil
            }
            self.redrawThread()
        }
    }

    private func loadOlder() {
        guard let current = open, current.hasOlder, !current.isLoadingOlder, let engine = signedIn?.engine else { return }
        open?.isLoadingOlder = true
        redrawThread()
        Task { await engine.loadOlder(current.id) }
    }

    private func markRead() {
        guard foreground, let current = open, let seq = current.timeline.highSeq,
              let engine = signedIn?.engine else { return }
        Task { await engine.markRead(threadID: current.id, seq: seq) }
    }

    private func noteDecisions() {
        guard let current = open, current.loaded else { return }
        let id = current.id.rawValue
        let waiting = !current.timeline.pendingApprovals.isEmpty
        if waiting != needsDecision.contains(id) {
            if waiting { needsDecision.insert(id) } else { needsDecision.remove(id) }
            rebuildLists()
        }
    }

    private func redrawThread() {
        guard let current = open else {
            thread = nil
            machine.update(threadID: nil, thread: nil, desktop: nil, connection: connection)
            terminals.update(threadID: nil, terminals: nil, thread: nil)
            taskWatcher.update(threadID: nil, active: false, running: false, awaited: nil)
            scheduleRedraw(at: nil)
            return
        }
        terminals.update(threadID: current.id, terminals: nil,
                         thread: threads.first { $0.id == current.id })
        if let api = nano?.api {
            let made = current.timeline.entries.compactMap { entry -> ArtifactCreated? in
                if case .artifact(let artifact) = entry.kind { artifact } else { nil }
            }
            thumbnails.want(api: api, threadID: current.id, artifacts: made)
        }
        let pending = current.outbox.compactMap { row -> PendingSend? in
            guard let text = row.text else { return nil }
            var steer = false
            if case .message(let message) = row.kind { steer = message.mode == .steer }
            var failure: String?
            if case .failed(let code, let message) = row.state {
                failure = message.isEmpty ? code.rawValue : message
            }
            return PendingSend(clientMsgID: Self.messageID(row), text: text, isSteer: steer, failure: failure)
        }
        let inputs = ThreadInputs(
            threadID: current.id.rawValue,
            thread: threads.first { $0.id == current.id },
            timeline: current.timeline,
            streaming: current.streaming,
            pending: pending,
            connection: connection,
            isLoadingOlder: current.isLoadingOlder,
            hasOlder: current.hasOlder,
            answeredApprovals: current.answered,
            expiredArtifacts: current.expiredArtifacts,
            thumbnails: thumbnails.files,
            shutsDownAfterSecs: settings.values?.warmToColdSecs,
            models: models,
            modelChange: current.modelChange,
            tasks: current.tasks,
            taskSamples: taskWatcher.samples(for: current.id),
            threads: threads,
            needsDecision: needsDecision)
        let now = Date()
        var next = ThreadMapper.screen(inputs, now: now)
        let awake = threads.first { $0.id == current.id }?.state == .active
        next.entries = ThreadMapper.withChanges(next.entries, read: current.changes, mayAsk: awake && !next.turnOpen)
        next.arrival = arrival(in: next)
        if thread != next { thread = next }
        machine.update(
            threadID: current.id, thread: threads.first { $0.id == current.id },
            desktop: current.desktop.map { DesktopInfo(running: $0.running, control: $0.control) }
                ?? current.timeline.desktop.map { DesktopInfo(running: $0.running, control: $0.control) },
            connection: connection)
        scheduleRedraw(at: ThreadMapper.nextChange(inputs, now: now))
        // Last: stopping the watcher redraws again, without its samples.
        taskWatcher.update(
            threadID: current.id, active: inputs.thread?.state == .active, running: !next.tasks.running.isEmpty,
            awaited: next.status?.taskID)
    }

    /// What the screen is to do for the link that opened it. An artifact is
    /// opened as a tap on its card would, once the thread holds it.
    private func arrival(in screen: ThreadScreenState) -> ThreadArrival? {
        switch open?.arrival {
        case .reply: return .writing
        case .artifact(let id):
            for case .artifact(let artifact) in screen.entries where artifact.id == id {
                if let link = artifact.link { return .link(link) }
                open?.arrival = nil
                openArtifact(id)
            }
            return nil
        case .thread, nil: return nil
        }
    }

    // MARK: Artifacts

    private func openArtifact(_ id: String) {
        guard let current = open, let api = nano?.api else { return }
        for entry in current.timeline.entries {
            if case .artifact(let artifact) = entry.kind, artifact.artifactID.rawValue == id {
                // Linked artifacts open outside the app from their card; only
                // stored bytes come here.
                guard artifact.stored else { return }
                artifacts.open(api: api, threadID: current.id, artifact: artifact)
                return
            }
        }
    }

    // MARK: Push

    /// `PUT /v1/devices/{device_id}` with the token, once per session and
    /// token. A refusal is not shown.
    private func registerDevice() {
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

    /// A tap on a push or on the Live Activity: open its thread (once the
    /// list shows it is still the user's). The thread subscribes from the
    /// device's own position.
    private func open(_ link: LiveLink) {
        guard signedIn != nil else {
            askedFor = link
            return
        }
        if threads.contains(where: { $0.id.rawValue == link.threadID }) {
            arrive(link)
        } else {
            // Not in the list yet: wait for the next refresh (a few seconds)
            // before saying it is gone.
            awaited = link
            Task {
                try? await Task.sleep(for: .seconds(8))
                guard self.awaited == link else { return }
                self.awaited = nil
                self.show("That thread is no longer here")
            }
        }
    }

    private func openAwaited() {
        guard let link = awaited, threads.contains(where: { $0.id.rawValue == link.threadID }) else { return }
        awaited = nil
        arrive(link)
    }

    private func arrive(_ link: LiveLink) {
        select(link.threadID)
        guard link.place != .thread else { return }
        open?.arrival = link.place
        redrawThread()
    }

    /// The `client_msg_id` the server will echo in `message.user` for this
    /// row: a thread's creation carries its first message's id inside.
    private static func messageID(_ row: OutboxRow) -> String {
        switch row.kind {
        case .message(let message): return message.clientMsgID
        case .createThread(let create): return create.message?.clientMsgID ?? row.clientMsgID
        }
    }

    // MARK: Lists

    private func rebuildLists() {
        let rows = ThreadMapper.rows(threads, needsDecision: needsDecision, now: Date())
        let next = SidebarState(
            rows: rows, selectedID: open?.id.rawValue, accountName: email,
            spendText: account.monthSpendMicros.map { "\(Formats.money($0)) this month" } ?? "",
            budgetFraction: budgetFraction, connection: connection, pinnedIDs: sidebar.pinnedIDs)
        if sidebar != next { sidebar = next }

        let repos = account.repos
        let choices = (repos?.installations ?? []).flatMap { $0.repos }.map {
            RepoChoice(owner: $0.owner, name: $0.name, defaultBranch: $0.defaultBranch)
        }
        let models = account.models.map(ModelChoice.init)
        if models != self.models {
            self.models = models
            // The open thread's composer offers them too.
            if open != nil { redrawThread() }
        }
        let form = NewThreadState(
            repos: choices, models: models,
            defaultModelID: account.me?.settings.defaultModel, recent: Array(rows.prefix(5)),
            connection: connection, githubLinked: repos?.githubLogin != nil, isLoadingRepos: account.loadingRepos)
        if newThread != form { newThread = form }
    }

    private var budgetFraction: Double? {
        guard let budget = account.me?.settings.monthlyBudgetUSDMicros, budget > 0,
              let spent = account.monthSpendMicros else {
            return nil
        }
        return min(1, Double(spent) / Double(budget))
    }

    // MARK: Password

    /// Nil when changed. The old password is checked by signing in with it
    /// (`AuthSession.changePassword`), so a wrong one changes nothing.
    private func changePassword(from old: String, to new: String) async -> String? {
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

    // MARK: Deleting the account

    /// `DELETE /v1/me` with a token refreshed just before (once more on
    /// 403 `recent_sign_in_required`), then signed out here. The devices
    /// are gone with the account: no device call follows.
    private func deleteAccount() async -> String? {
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

    // MARK: Files and changes

    private func listWorkspace(_ threadID: String, path: String) async -> Result<WorkspaceListing, WorkspaceProblem> {
        guard let api = nano?.api, let id = UUIDString(threadID) else { return .failure(.unavailable) }
        do {
            let answer = try await api.files(id, path: path.isEmpty ? nil : path)
            switch answer {
            case .directory(let listing):
                let entries = listing.entries.map { entry in
                    WorkspaceEntry(
                        name: entry.name, kind: Self.entryKind(entry.kind),
                        size: entry.kind == .directory ? nil : entry.bytes.map(Formats.bytes))
                }
                return .success(.directory(entries: entries, truncated: listing.truncated))
            case .file(let file):
                return .success(.file(path: file.path, size: Formats.bytes(file.bytes), text: file.text,
                                      truncated: file.truncated))
            }
        } catch {
            return .failure(workspaceProblem(error))
        }
    }

    private func readDiff(_ threadID: String) async -> Result<[RepoDiffState], WorkspaceProblem> {
        guard let api = nano?.api, let id = UUIDString(threadID) else { return .failure(.unavailable) }
        do {
            let answer = try await api.diff(id)
            let repos = await Task.detached(priority: .userInitiated) { answer.repos.map(DiffParser.repo) }.value
            return .success(repos)
        } catch {
            return .failure(workspaceProblem(error))
        }
    }

    private static func entryKind(_ kind: FileKind) -> WorkspaceEntryKind {
        switch kind {
        case .file: .file
        case .directory: .directory
        case .symlink: .symlink
        default: .other
        }
    }

    private func workspaceProblem(_ error: any Error) -> WorkspaceProblem {
        guard let api = error as? APIError else { return .other("Something went wrong. Try again.") }
        if api.isNetwork { return .offline }
        switch api.code {
        case .threadNotActive: return .asleep
        case .pathNotFound: return .notFound
        case .unavailable: return .unavailable
        case .accountDeleting:
            sessionEnded(.accountDeleting)
            return .other("This account is being deleted.")
        default: return .other(api.message.isEmpty ? api.code.rawValue : api.message)
        }
    }

    /// The "Changes" card after `turnEndID` came on screen: read the diff
    /// once for that turn end, only while the thread is awake. A failure
    /// or an empty diff shows nothing.
    private func loadChanges(after turnEndID: String) {
        guard let current = open, current.changes[turnEndID] == nil,
              threads.first(where: { $0.id == current.id })?.state == .active else { return }
        open?.changes[turnEndID] = []
        let threadID = current.id
        Task {
            let result = await self.readDiff(threadID.rawValue)
            guard self.open?.id == threadID else { return }
            if case .success(let repos) = result { self.open?.changes[turnEndID] = repos }
            self.redrawThread()
        }
    }

    // MARK: Background tasks

    /// A slice of a task's output for the output page. Read into the page
    /// and kept nowhere else.
    private func readTask(
        _ threadID: String, taskID: String, offset: Int64?, limit: Int
    ) async -> Result<TaskOutputPage, TaskProblem> {
        let engine: SyncEngine, id: UUIDString
        switch reachTasks(threadID) {
        case .success(let reached): (engine, id) = reached
        case .failure(let problem): return .failure(problem)
        }
        do {
            let output = try await engine.taskOutput(threadID: id, taskID: taskID, offset: offset, limit: Int64(limit))
            let stoppedBy = open?.id == id ? open?.tasks.first { $0.id == taskID }?.stoppedBy : nil
            return .success(TaskOutputPage(output, stoppedBy: stoppedBy))
        } catch {
            return .failure(taskProblem(error))
        }
    }

    /// Stop a task; the engine puts the answer in the thread's list, and the
    /// `task.ended` that follows says who stopped it.
    private func stopTask(_ threadID: String, taskID: String) async -> TaskProblem? {
        let engine: SyncEngine, id: UUIDString
        switch reachTasks(threadID) {
        case .success(let reached): (engine, id) = reached
        case .failure(let problem): return problem
        }
        do {
            try await engine.stopTask(threadID: id, taskID: taskID)
            return nil
        } catch {
            return taskProblem(error)
        }
    }

    /// The engine and the thread, when a task route may be called: only for
    /// an active thread (the routes must not be used to poke a sleeping
    /// machine; they would refuse anyway) and while the server is reachable.
    private func reachTasks(_ threadID: String) -> Result<(SyncEngine, UUIDString), TaskProblem> {
        guard let engine = signedIn?.engine, let id = UUIDString(threadID) else { return .failure(.unavailable) }
        guard threads.first(where: { $0.id == id })?.state == .active else { return .failure(.asleep) }
        guard connection != .offline else { return .failure(.offline) }
        return .success((engine, id))
    }

    private func taskProblem(_ error: any Error) -> TaskProblem {
        if let api = error as? APIError, api.code == .accountDeleting {
            sessionEnded(.accountDeleting)
        }
        return TaskProblem(error)
    }

    /// Redraw the thread at `date`, when its screen changes by the clock
    /// alone. One timer: a new date replaces the old one.
    private func scheduleRedraw(at date: Date?) {
        if timedRedraw?.at == date { return }
        timedRedraw?.task.cancel()
        timedRedraw = nil
        guard let date else { return }
        let task = Task { [weak self] in
            // A little past the moment, so the redraw sees it as passed.
            try? await Task.sleep(for: .seconds(max(0, date.timeIntervalSinceNow) + 0.05))
            guard !Task.isCancelled, let self else { return }
            self.timedRedraw = nil
            self.redrawThread()
        }
        timedRedraw = (date, task)
    }

    private static func desktop(_ info: DesktopInfo) -> DesktopState {
        DesktopState(running: info.running, control: info.control, reason: "")
    }

    // MARK: Small things

    private func show(_ text: String) {
        toast = ToastState(text: text)
    }

    private static func message(_ error: any Error) -> String {
        if let shown = error as? ShownError { return shown.text }
        if let api = error as? APIError {
            if api.isNetwork { return "Can't reach the server" }
            return api.message.isEmpty ? api.code.rawValue : api.message
        }
        if let auth = error as? AuthError {
            switch auth {
            case .rejected(_, let message): return message.isEmpty ? "Wrong email or password" : message
            case .network: return "Can't reach the sign-in server"
            case .configuration: return "Check the server's addresses and key."
            default: return String(describing: auth)
            }
        }
        return String(describing: error)
    }

    private static var version: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "0"
        let build = info?["CFBundleVersion"] as? String ?? "0"
        return "\(short) (\(build))"
    }

    // MARK: Where the server's addresses are kept

    /// Not secrets: the addresses and Supabase's publishable key. A launch
    /// argument (`-nanodeURL …`) wins over what was saved, which wins over
    /// the build's defaults (`Config/Local.xcconfig`).
    private enum Keys {
        static let nanodeURL = "nanodeURL"
        static let supabaseURL = "supabaseURL"
        static let publishableKey = "publishableKey"
        static let email = "lastEmail"
        static let signedIn = "signedIn"
        static let lastThread = "lastThread"
    }

    private static func storedServer(_ defaults: UserDefaults) -> ServerConfig {
        let info = Bundle.main.infoDictionary
        func value(_ key: String, _ plist: String) -> String {
            if let saved = defaults.string(forKey: key), !saved.isEmpty { return saved }
            return (info?[plist] as? String) ?? ""
        }
        return ServerConfig(
            controlPlaneURL: value(Keys.nanodeURL, "NanodeDefaultURL"),
            supabaseURL: value(Keys.supabaseURL, "NanodeDefaultSupabaseURL"),
            publishableKey: value(Keys.publishableKey, "NanodeDefaultPublishableKey"))
    }

    private static func store(_ server: ServerConfig, in defaults: UserDefaults) {
        defaults.set(server.controlPlaneURL.trimmingCharacters(in: .whitespaces), forKey: Keys.nanodeURL)
        defaults.set(server.supabaseURL.trimmingCharacters(in: .whitespaces), forKey: Keys.supabaseURL)
        defaults.set(server.publishableKey.trimmingCharacters(in: .whitespaces), forKey: Keys.publishableKey)
    }

    private static func clientConfig(_ server: ServerConfig) -> NanodeClient.ServerConfig? {
        guard server.isComplete,
              let nanode = URL(string: server.controlPlaneURL.trimmingCharacters(in: .whitespaces)),
              let supabase = URL(string: server.supabaseURL.trimmingCharacters(in: .whitespaces)) else { return nil }
        return NanodeClient.ServerConfig(
            nanodeURL: nanode, supabaseURL: supabase,
            publishableKey: server.publishableKey.trimmingCharacters(in: .whitespaces))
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

/// An error whose words are meant for the person reading the screen.
nonisolated struct ShownError: LocalizedError {
    var text: String
    init(_ text: String) { self.text = text }
    var errorDescription: String? { text }
}
