import Foundation
import NanodeProto
import Observation

/// The demo: sample threads plus a scripted agent, no network. Selected by
/// `AppEnvironment.demo`.
///
/// Launch arguments pick a starting scene (for screenshots and reviews):
/// `-demoScene signin | notallowed | new | run | decision | done | machine |
/// machine-control | machine-elsewhere | artifact-video | artifact-image | artifact-text |
/// artifact-diff | artifact-pdf | artifact-file | settings | github | secrets |
/// delete-account | files | diff | terminal | idle | working | paused |
/// shutdown | offline-thread | machine-asleep | task-output | tasks-list | agent-sheet |
/// <thread id>`. Background work's threads are in `SampleBackground`. `machine-asleep` opens a
/// paused machine's panel, whose screen and terminal start it on a tap;
/// `machine-elsewhere` one whose control another device took.
/// The machine's states: `idle` (running after a
/// turn, counting down to its pause), `working`, `paused`, `shutdown`.
/// `-demoSheet machine` opens the machine sheet over the scene.
@Observable
final class DemoAppModel: AppModel {
    var session: SessionState
    var sidebar: SidebarState
    var newThread: NewThreadState
    /// Drawn with every word there is, so no words are left to add to it.
    var thread: ThreadScreenState? {
        didSet { liveWords?.show([:]) }
    }
    let liveWords: LiveWords? = LiveWords()
    var settings: SettingsState
    var toast: ToastState?
    var machineView: MachineViewState = .idle
    var terminal: TerminalPanelState = SampleTerminal.state
    @ObservationIgnored let terminalPipe = TerminalPipe()
    @ObservationIgnored var terminalShown = false
    var artifactViewer: ArtifactViewerState?

    @ObservationIgnored private var threads: [String: DemoThread] = [:]
    /// The sidebar's order.
    @ObservationIgnored private var order: [String] = []
    @ObservationIgnored private var players: [String: DemoPlayer] = [:]
    @ObservationIgnored private var counter = 0
    /// Background work's moving parts: the tasks' logs and the demo's clock.
    @ObservationIgnored let background = DemoBackgroundStore()

    init(launchArguments: [String] = []) {
        let demoServer = ServerAddresses(
            controlPlaneURL: SampleData.server,
            supabaseURL: "https://northwind.supabase.co",
            publishableKey: "sb_publishable_demo"
        )
        session = .signedIn
        sidebar = SidebarState(
            rows: [], selectedID: nil, accountName: SampleData.account,
            spendText: "$18.40 this month", budgetFraction: 0.46, connection: .live,
            pinnedIDs: ["ratelimit", "review482"])
        newThread = NewThreadState(
            repos: SampleData.repos, models: SampleData.models, defaultModelID: "claude-opus-5-5",
            recent: [], connection: .live, githubLinked: true, isLoadingRepos: false)
        settings = SampleSettings.state(email: SampleData.account, server: SampleData.server, version: Self.version)

        for t in SampleData.threads() {
            threads[t.id] = t
            order.append(t.id)
        }
        showRows()

        let scene = LaunchArgument.value("-demoScene", in: launchArguments) ?? "new"
        switch scene {
        case "signin": session = .signedOut(SignInState(server: demoServer, lastEmail: nil))
        case "notallowed": session = .notAllowed(email: SampleData.account, server: SampleData.server)
        case "new": break
        case "offline": newThread.connection = .offline
        case "offline-thread":
            threads["node22"]?.connection = .offline
            select("node22")
        case "run": startDemo(text: Self.request, repo: SampleData.repos[0])
        case "decision": startDemo(text: Self.request, repo: SampleData.repos[0], hurried: true)
        case "done", "idle":
            startDemo(text: Self.request, repo: SampleData.repos[0], hurried: true) { p in
                try await DemoStories.flake(p)
                try await DemoStories.flakePushed(p)
            }
        case "long":
            let long = SampleData.long()
            threads[long.id] = long
            select(long.id)
        case "machine", "files", "diff", "terminal", "working": select("node22")
        case "task-output", "tasks-list": select("waiting")
        case "agent-sheet": select("agents")
        case "paused": select("ratelimit")
        case "shutdown": select("cimondays")
        case "machine-control":
            select("node22")
            demoControl = (.user, true)
        case "machine-elsewhere":
            select("node22")
            demoControl = (.user, false)
        case "machine-asleep":
            select("ratelimit")
            terminal.phase = .asleep
        case let name where name.hasPrefix("artifact-"):
            select("ratelimit")
            let ids = [
                "artifact-video": "art-video", "artifact-image": "art-shot", "artifact-text": "art-file",
                "artifact-diff": "art-diff", "artifact-pdf": "art-pdf", "artifact-file": "art-zip",
            ]
            if let id = ids[name] { openArtifact(id) }
        default: if threads[scene] != nil { select(scene) }
        }
        startBackgroundDemo()
        self.demoServer = demoServer
        // Drawn before the panel is first shown, as the live app's is.
        machineView.phase = demoPhase
        machineView.offline = isOffline
    }

    private static let request = "Retry the Safari checkout flake"
    @ObservationIgnored private var demoServer: ServerAddresses = .empty
    /// Who holds control when the panel first opens, and whether it was taken on this device.
    @ObservationIgnored private var demoControl: (holder: ControlState, here: Bool) = (.agent, false)
    private var demoPhase: LiveViewPhase {
        switch thread?.power.phase {
        case .starting: .starting
        case .waitingForMachine: .waitingForMachine
        default: thread?.power.isOn == false ? .asleep : .sample
        }
    }
    private var isOffline: Bool { thread?.connection == .offline }

    // MARK: The machine panel (a drawn sample screen; no network)

    var machineActions: MachineActions {
        MachineActions(
            panelVisible: { [weak self] visible in
                guard let self else { return }
                if visible {
                    self.machineView = MachineViewState(
                        phase: self.demoPhase, control: self.demoControl.holder, controlPending: false,
                        offline: self.isOffline, takenHere: self.demoControl.here)
                    self.demoControl = (.agent, false)
                } else {
                    // What it says stays: only control goes back.
                    self.machineView.control = .agent
                    self.machineView.takenHere = false
                    self.machineView.controlPending = false
                }
            },
            takeControl: { [weak self] in self?.changeControl(to: .user) },
            handBack: { [weak self] in self?.changeControl(to: .agent) },
            retry: {},
            wake: { [weak self] in self?.demoWake() }
        )
    }

    /// The asleep machine's tap: waking for a moment, then the sample screen.
    func demoWake() {
        guard machineView.phase == .asleep, let id = thread?.id else { return }
        change(id) { $0.state = .waking }
        terminal.phase = .opening(wakes: true)
        Task {
            try? await Task.sleep(for: .seconds(2))
            change(id) { $0.state = .active }
            terminal.phase = .live
            replayTerminal()
        }
    }

    private func changeControl(to holder: ControlState) {
        guard machineView.phase == .sample else { return }
        machineView.controlPending = true
        Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(600))
            guard let self, self.machineView.phase == .sample else { return }
            self.machineView.control = holder
            self.machineView.takenHere = holder == .user
            self.machineView.controlPending = false
        }
    }

    // MARK: Artifacts (bytes made on the phone)

    var artifactActions: ArtifactViewerActions {
        ArtifactViewerActions(close: { [weak self] in self?.artifactViewer = nil })
    }

    private static var version: String {
        let info = Bundle.main.infoDictionary
        let v = info?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let b = info?["CFBundleVersion"] as? String ?? "1"
        return "\(v) (\(b)) · demo"
    }

    // MARK: Actions

    var appActions: AppActions {
        AppActions(
            selectThread: { [weak self] id in self?.select(id) },
            newThread: { [weak self] in self?.showNewThread() },
            createThread: { [weak self] repo, branch, modelID, effort, text in
                self?.startDemo(text: text, repo: repo, modelID: modelID, effort: effort)
            },
            setPinned: { [weak self] id, pinned in self?.sidebar.setPinned(id, pinned) },
            archive: { [weak self] id in self?.remove(id, toast: "Archived") },
            delete: { [weak self] id in self?.remove(id, toast: "Deleted") },
            signIn: { [weak self] email, password, _ in
                try await Task.sleep(for: .milliseconds(700))
                if password == "wrong" { throw DemoError.badCredentials }
                self?.session = .signedIn
                self?.settings.email = email
            },
            signOut: { [weak self] in
                guard let self else { return }
                self.session = .signedOut(SignInState(server: self.demoServer, lastEmail: self.settings.email))
            },
            openSettings: {}
        )
    }

    var threadActions: ThreadActions {
        ThreadActions(
            send: { [weak self] text, mode in self?.send(text, mode: mode) },
            abort: { [weak self] in self?.abort() },
            pause: { [weak self] in await self?.pause() ?? false },
            decide: { [weak self] id, approve in self?.decide(id, approve: approve) },
            openArtifact: { [weak self] id in self?.openArtifact(id) },
            loadOlder: { [weak self] in self?.loadOlder() },
            markRead: { [weak self] in
                guard let self, let id = self.thread?.id, self.threads[id]?.unread == true else { return }
                self.change(id) { $0.unread = false }
            },
            loadChanges: { [weak self] turnEndID in
                guard let self, let id = self.thread?.id else { return }
                Task {
                    try? await Task.sleep(for: .milliseconds(900))
                    self.change(id) { $0.readChanges(after: turnEndID) }
                }
            },
            openTerminal: { [weak self] id in self?.terminal.selectedID = id },
            changeModel: { [weak self] modelID, effort in
                guard let self, let id = self.thread?.id else { return }
                self.change(id) { t in
                    t.model = modelID
                    t.effort = effort
                }
            },
            openThread: { [weak self] id in
                guard let self else { return }
                let name = UUIDString.demoName(id)
                if self.threads[name] == nil { self.toast = ToastState(text: "That thread was deleted") }
                self.select(name)
            }
        )
    }

    enum DemoError: LocalizedError {
        case badCredentials
        var errorDescription: String? {
            "That email and password don't match. (In the demo, any password but “wrong” works.)"
        }
    }

    // MARK: The threads

    /// Changes a thread, and draws what that changes: its screen while it
    /// is open, its row in the list.
    func change(_ id: String, _ body: (inout DemoThread) -> Void) {
        guard var t = threads[id] else { return }
        body(&t)
        // With nothing to do the machine pauses after a while, as a real
        // one does (Settings, "Pause when idle for").
        if t.turnOpen || t.state != .active {
            t.pausesAt = nil
        } else if t.pausesAt == nil {
            let deadline = Date.now.addingTimeInterval(TimeInterval(settings.values?.idleToWarmSecs ?? 300))
            t.pausesAt = deadline
            pauseWhenIdle(id, at: deadline)
        }
        threads[id] = t
        if thread?.id == id {
            thread = screen(t)
            if machineView.phase != demoPhase { machineView.phase = demoPhase }
        }
        showRows()
    }

    /// Something the agent is writing or running has grown to `text`. As in
    /// the live app, its first words draw the thread and the rest do not.
    func grow(_ id: String, item: String, _ kind: DeltaKind, to text: String) {
        guard let held = threads[id]?.streaming[item]?[kind], !held.isEmpty, !text.isEmpty else {
            return change(id) { $0.streaming[item] = [kind: text] }
        }
        threads[id]?.streaming[item] = [kind: text]
        if thread?.id == id { liveWords?.show(threads[id]?.words ?? [:]) }
    }

    func tasks(of id: String) -> TasksState? {
        threads[id].map { screen($0).tasks }
    }

    /// Who tells a thread's story.
    func player(for id: String) -> DemoPlayer {
        if let player = players[id] { return player }
        let player = DemoPlayer(model: self, threadID: id)
        players[id] = player
        return player
    }

    private func screen(_ t: DemoThread) -> ThreadScreenState {
        t.screen(
            among: threads.values.map(\.listed), needsDecision: needsDecision,
            shutsDownAfterSecs: settings.values?.warmToColdSecs)
    }

    private var needsDecision: Set<String> {
        Set(threads.values.filter { $0.pendingApproval != nil }.map(\.listed.id.rawValue))
    }

    private func showRows() {
        let listed = Dictionary(uniqueKeysWithValues: threads.map { ($0.key, $0.value.listed) })
        let rows = ThreadMapper.rows(Array(listed.values), needsDecision: needsDecision).map { row in
            var row = row
            row.id = UUIDString.demoName(row.id)
            return row
        }
        let byID = Dictionary(uniqueKeysWithValues: rows.map { ($0.id, $0) })
        let list = order.compactMap { byID[$0] }
        if sidebar.rows != list { sidebar.rows = list }
        let recent = Array(list.filter { $0.id != sidebar.selectedID }.prefix(5))
        if newThread.recent != recent { newThread.recent = recent }
    }

    func select(_ id: String) {
        guard let t = threads[id] else { return }
        thread = screen(t)
        sidebar.selectedID = id
        if t.unread { change(id) { $0.unread = false } } else { showRows() }
        if id == "agents", players[id] == nil { player(for: id).play(DemoStories.fanOut) }
    }

    private func showNewThread() {
        thread = nil
        sidebar.selectedID = nil
        showRows()
    }

    private func remove(_ id: String, toast text: String) {
        players[id]?.stop()
        players[id] = nil
        if thread?.id == id { thread = nil; sidebar.selectedID = nil }
        threads[id] = nil
        sidebar.setPinned(id, false)
        order.removeAll { $0 == id }
        showRows()
        toast = ToastState(text: text)
    }

    /// A new thread, and the agent at work in it. Told `hurried`, the story
    /// is already at the point that the scene is about.
    private func startDemo(
        text: String, repo: RepoChoice?, modelID: String? = nil, effort: String? = nil,
        hurried: Bool = false, story: @escaping DemoPlayer.Story = DemoStories.flake
    ) {
        counter += 1
        let id = "demo-\(counter)"
        var t = DemoThread(
            id, text.count > 48 ? String(text.prefix(46)) + "…" : text, repo: repo?.fullName, ago: hurried ? 96 : 0,
            cents: 2)
        t.model = modelID ?? t.model
        t.effort = effort
        t.message(text)
        t.state = .waking
        threads[id] = t
        order.insert(id, at: 0)
        select(id)
        player(for: id).play(hurried: hurried, story)
    }

    // MARK: Thread actions

    private func send(_ text: String, mode: SendMode) {
        guard let id = thread?.id, let t = threads[id] else { return }
        change(id) { thread in
            thread.wind(ago: 0)
            thread.message(text, mode: mode == .steer ? .steer : .queue)
        }
        // A turn at work hears it at its next step; any other thread takes
        // a short one to answer.
        guard !player(for: id).isPlaying, !t.turnOpen else { return }
        let asleep = t.state != .active
        if asleep { change(id) { $0.machine(.waking, .userMessage) } }
        player(for: id).play { p in
            try await p.wait(asleep ? 2.2 : 0.6)
            p.change { thread in
                if asleep { thread.machine(.active, .userMessage) }
                thread.startTurn()
            }
            try await DemoStories.answer(p)
        }
    }

    private func abort() {
        guard let id = thread?.id else { return }
        player(for: id).stop()
    }

    private func decide(_ approvalID: String, approve: Bool) {
        guard let id = thread?.id else { return }
        let story: DemoPlayer.Story =
            switch UUIDString.demoName(approvalID) {
            case "ap-push-main": approve ? DemoStories.flakePushed : DemoStories.flakeKept
            default: approve ? DemoStories.backfill : DemoStories.noBackfill
            }
        player(for: id).play(story)
    }

    func diff(of id: String) -> [RepoDiffState] { threads[id]?.workspaceDiff ?? [] }

    private func openArtifact(_ artifactID: String) {
        let id = UUIDString.demoName(artifactID)
        var title = "Artifact"
        var isVideo = false
        for t in threads.values {
            for event in t.events {
                guard case .artifactCreated(let made) = event.body, made.artifactID == UUIDString(demo: id) else {
                    continue
                }
                title = made.title
                isVideo = made.kind == .video
            }
        }
        artifactViewer = ArtifactViewerState(id: id, title: title, isVideo: isVideo, phase: .loading)
        Task { [weak self] in
            async let content = SampleArtifacts.content(for: id)
            try? await Task.sleep(for: .milliseconds(500))
            let ready = await content
            guard let self, self.artifactViewer?.id == id else { return }
            self.artifactViewer?.phase = ready.map { .ready($0) } ?? .expired
        }
    }

    private func loadOlder() {
        guard let id = thread?.id, let t = threads[id], t.unloaded > 0, !t.isLoadingOlder else { return }
        change(id) { $0.isLoadingOlder = true }
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(1))
            self?.change(id) { t in
                t.unloaded = 0
                t.isLoadingOlder = false
            }
        }
    }

    // MARK: The machine's power, as the server's patches would move it

    private func pauseWhenIdle(_ id: String, at deadline: Date) {
        Task { [weak self] in
            // The server's patch lands a moment after the deadline.
            try? await Task.sleep(for: .seconds(deadline.timeIntervalSinceNow + 2))
            guard let self, self.threads[id]?.pausesAt == deadline else { return }
            self.pauseMachine(id)
        }
    }

    /// The sheet's Pause now: refused while a turn is open, as the server does.
    private func pause() async -> Bool {
        guard let t = thread else { return false }
        try? await Task.sleep(for: .milliseconds(500))
        guard t.power.canPause else {
            toast = ToastState(text: "A turn is open. Stop it first.")
            return false
        }
        pauseMachine(t.id)
        return true
    }

    /// Pausing, then paused a moment later.
    private func pauseMachine(_ id: String) {
        change(id) { $0.state = .pausing }
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            guard let self, self.threads[id]?.state == .pausing else { return }
            let shutsDownAfter = TimeInterval(self.settings.values?.warmToColdSecs ?? 259_200)
            self.change(id) { t in
                t.wind(ago: 0)
                t.machine(.warm)
                t.shutsDownAt = .now.addingTimeInterval(shutsDownAfter)
            }
        }
    }
}
