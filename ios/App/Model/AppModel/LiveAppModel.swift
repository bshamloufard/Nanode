import Foundation
import NanodeClient
import NanodeProto
import NanodeSync
import Observation

/// The real model: NanodeKit's engine mapped onto the screens' view state.
///
/// It owns no protocol logic. The engine decides what is applied and
/// stored; this class keeps what the engine emitted for the thread on
/// screen and redraws the view state from it. What it is made of is here;
/// what it does is by subject in the files beside this one, which is why so
/// little of it is `private`.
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
    let liveWords: LiveWords? = LiveWords()

    // MARK: What the engine gave us

    @ObservationIgnored var nano: NanodeSession?
    @ObservationIgnored var signedIn: NanodeSession.SignedIn?
    @ObservationIgnored var updatesTask: Task<Void, Never>?
    @ObservationIgnored var threads: [NanodeThread] = []
    @ObservationIgnored var connection: ConnectionStatus = .connecting
    @ObservationIgnored var open: ThreadOnScreen?
    /// What of the thread list `thread` was last drawn from.
    @ObservationIgnored var drawnFrom: ThreadsNearby?
    /// Threads known, from their own log on this device, to have an
    /// approval waiting.
    @ObservationIgnored var needsDecision: Set<String> = []
    /// `me`, its settings, usage, GitHub and secrets (phase D).
    @ObservationIgnored let account: AccountController
    /// Set while `DELETE /v1/me` runs: the session's end is ours to handle.
    @ObservationIgnored var deletingAccount = false
    @ObservationIgnored var email = ""
    @ObservationIgnored let defaults: UserDefaults
    @ObservationIgnored var pinsKey: String?
    @ObservationIgnored var foreground = true
    /// The thread to reopen at launch, until the list has it or the user
    /// goes somewhere else.
    @ObservationIgnored var restoreThread: String?
    /// The machine panel's live view and control (phase C).
    @ObservationIgnored let machine = MachineController()
    /// Stored artifacts opened from their cards.
    @ObservationIgnored let artifacts = ArtifactOpener()
    /// The open thread's screenshot and recording thumbnails.
    @ObservationIgnored let thumbnails = ArtifactThumbnails()
    @ObservationIgnored let push = PushCoordinator.shared
    /// The thread's terminal (phase D).
    @ObservationIgnored let terminals = TerminalController()
    /// What a push's tap or the Live Activity asked for before the session
    /// was running.
    @ObservationIgnored var askedFor: LiveLink?
    /// The same, for a thread the list did not hold yet.
    @ObservationIgnored var awaited: LiveLink?
    @ObservationIgnored let activity = LiveActivityController.shared
    /// The token last sent with `PUT /v1/devices/{id}` in this session.
    @ObservationIgnored var registeredToken: String?
    /// What `GET /v1/models` lists: the new-thread page's and the thread
    /// composer's model chips.
    @ObservationIgnored var models: [ModelChoice] = []
    /// Model changes go out one at a time, in the order they were picked.
    @ObservationIgnored var modelTask: Task<Void, Never>?
    @ObservationIgnored var modelRequests = 0
    /// Samples the open thread's running tasks while they are on screen.
    @ObservationIgnored let taskWatcher = TaskWatcher()
    /// One redraw set for when the thread screen changes by the clock alone
    /// (``ThreadMapper/nextChange(_:now:)``), and when.
    @ObservationIgnored var timedRedraw: (at: Date, task: Task<Void, Never>)?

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

    // MARK: Words for the user

    func show(_ text: String) {
        toast = ToastState(text: text)
    }

    static func message(_ error: any Error) -> String {
        if let shown = error as? ShownError { return shown.text }
        if let api = error as? APIError {
            if api.isNetwork { return "Can't reach the server" }
            return api.code.words(api.message)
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
}

/// An error whose words are meant for the person reading the screen.
nonisolated struct ShownError: LocalizedError {
    var text: String
    init(_ text: String) { self.text = text }
    var errorDescription: String? { text }
}
