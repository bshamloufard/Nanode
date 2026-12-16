import Foundation
import Observation

/// The demo: sample threads plus a scripted agent, no network. Selected by
/// `AppEnvironment.demo`.
///
/// Launch arguments pick a starting scene (for screenshots and reviews):
/// `-demoScene signin | notallowed | new | run | decision | done | machine |
/// machine-control | machine-elsewhere | artifact-video | artifact-image | artifact-text |
/// artifact-diff | artifact-pdf | artifact-file | settings | github | secrets |
/// delete-account | files | diff | terminal | idle | working | paused |
/// shutdown | machine-asleep | task-output | tasks-list | agent-sheet |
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
    var thread: ThreadScreenState?
    var settings: SettingsState
    var toast: ToastState?
    var machineView: MachineViewState = .idle
    var terminal: TerminalPanelState = SampleTerminal.state
    @ObservationIgnored let terminalPipe = TerminalPipe()
    @ObservationIgnored var terminalShown = false
    var artifactViewer: ArtifactViewerState?

    @ObservationIgnored private var store: [String: ThreadScreenState] = [:]
    @ObservationIgnored private var rows: [String: ThreadRowState] = [:]
    @ObservationIgnored private var order: [String] = []
    @ObservationIgnored private var scripts: [String: DemoScript] = [:]
    @ObservationIgnored private var counter = 0
    /// Background work's moving parts: the tasks' logs and the demo's clock.
    @ObservationIgnored let background = DemoBackgroundStore()

    init(launchArguments: [String] = []) {
        let demoServer = ServerConfig(
            controlPlaneURL: SampleData.server,
            supabaseURL: "https://northwind.supabase.co",
            publishableKey: "sb_publishable_demo"
        )
        session = .signedIn
        sidebar = SidebarState(rows: [], selectedID: nil, accountName: SampleData.account,
                               spendText: "$18.40 this month", budgetFraction: 0.46, connection: .live,
                               pinnedIDs: ["ratelimit", "review482"])
        newThread = NewThreadState(repos: SampleData.repos, models: SampleData.models, defaultModelID: "claude-opus-5-5",
                                   recent: [], connection: .live, githubLinked: true, isLoadingRepos: false)
        settings = SampleSettings.state(email: SampleData.account, server: SampleData.server, version: Self.version)

        for var t in SampleData.threads() {
            t.model = SampleData.model()
            store[t.id] = t
            rows[t.id] = SampleData.row(for: t, unread: SampleData.unreadIDs.contains(t.id))
            order.append(t.id)
        }
        rebuildLists()

        let scene = launchArguments.firstIndex(of: "-demoScene").flatMap { i in
            launchArguments.indices.contains(i + 1) ? launchArguments[i + 1] : nil
        } ?? "new"
        switch scene {
        case "signin": session = .signedOut(SignInState(server: demoServer, lastEmail: nil))
        case "notallowed": session = .notAllowed(email: SampleData.account, server: SampleData.server)
        case "new": break
        case "run": startDemo(text: "Retry the Safari checkout flake", repo: SampleData.repos[0], jumpTo: .sent)
        case "decision": startDemo(text: "Retry the Safari checkout flake", repo: SampleData.repos[0], jumpTo: .decision)
        case "done", "idle":
            startDemo(text: "Retry the Safari checkout flake", repo: SampleData.repos[0], jumpTo: .sent)
            if let id = sidebar.selectedID { scripts[id]?.finishInstantly() }
        case "machine", "files", "diff", "working": select("node22")
        case "task-output", "tasks-list": select("waiting")
        case "agent-sheet": select("agents")
        case "paused": select("ratelimit")
        case "shutdown": select("cimondays")
        case "terminal":
            select("node22")
            demoStartsInTerminal = true
        case "machine-control":
            select("node22")
            demoControl = (.user, true)
        case "machine-elsewhere":
            select("node22")
            demoControl = (.user, false)
        case "machine-asleep":
            select("ratelimit")
            demoMachineAsleep = true
            terminal.phase = .asleep
        case let name where name.hasPrefix("artifact-"):
            select("ratelimit")
            let ids = ["artifact-video": "art-video", "artifact-image": "art-shot", "artifact-text": "art-file",
                       "artifact-diff": "art-diff", "artifact-pdf": "art-pdf", "artifact-file": "art-zip"]
            if let id = ids[name] { openArtifact(id) }
        default: if store[scene] != nil { select(scene) }
        }
        startBackgroundDemo()
        self.demoServer = demoServer
        // Drawn before the panel is first shown, as the live app's is.
        machineView.phase = demoMachineAsleep ? .asleep : .sample
    }

    @ObservationIgnored private var demoServer: ServerConfig = .empty
    /// Who holds control when the panel first opens, and whether it was taken on this device.
    @ObservationIgnored private var demoControl: (holder: ControlState, here: Bool) = (.agent, false)
    /// `-demoScene terminal`: the terminal comes in front once the panel is up to hear it.
    @ObservationIgnored private var demoStartsInTerminal = false
    /// `-demoScene machine-asleep`: the machine waits for the user's tap.
    @ObservationIgnored private var demoMachineAsleep = false

    // MARK: The machine panel (a drawn sample screen; no network)

    var machineActions: MachineActions {
        MachineActions(
            panelVisible: { [weak self] visible in
                guard let self else { return }
                if visible {
                    self.machineView = MachineViewState(
                        phase: self.demoMachineAsleep ? .asleep : .sample, control: self.demoControl.holder, controlPending: false,
                        offline: false, lastToolLine: self.thread?.machine.detail,
                        takenHere: self.demoControl.here)
                    self.demoControl = (.agent, false)
                    if self.demoStartsInTerminal {
                        self.demoStartsInTerminal = false
                        self.terminal.expandRequest += 1
                    }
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
        guard demoMachineAsleep else { return }
        demoMachineAsleep = false
        machineView.phase = .starting
        terminal.phase = .opening(wakes: true)
        Task {
            try? await Task.sleep(for: .seconds(2))
            if machineView.phase == .starting { machineView.phase = .sample }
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
            self.toast = ToastState(text: holder == .user ? "You're driving. The agent still sees the screen." : "Back to the agent")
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
                self?.startDemo(text: text, repo: repo, branch: branch, model: SampleData.model(modelID, effort: effort),
                                jumpTo: .sent)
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
            openMachine: {},
            markRead: { [weak self] in
                guard let self, let id = self.thread?.id, self.rows[id]?.unread == true else { return }
                self.updateRow(id) { $0.unread = false }
            },
            loadChanges: { [weak self] turnEndID in
                guard let self, let id = self.thread?.id else { return }
                Task {
                    try? await Task.sleep(for: .milliseconds(900))
                    let files = DiffParser.changedFiles(SampleSettings.diff)
                    self.mutate(id) { t in
                        t.entries = t.entries.map { entry in
                            if case .changes(let c) = entry, c.id == turnEndID {
                                return .changes(ChangesState(id: c.id, files: files))
                            }
                            return entry
                        }
                    }
                }
            },
            openTerminal: { [weak self] id in
                self?.terminal.selectedID = id
                self?.terminal.expandRequest += 1
            },
            changeModel: { [weak self] modelID, effort in
                guard let self, let id = self.thread?.id else { return }
                self.mutate(id) { t in t.model = SampleData.model(modelID, effort: effort) }
            },
            openThread: { [weak self] id in
                guard let self else { return }
                if self.state(of: id) == nil { self.toast = ToastState(text: "That thread was deleted") }
                self.select(id)
            }
        )
    }

    enum DemoError: LocalizedError {
        case badCredentials
        var errorDescription: String? { "That email and password don't match. (In the demo, any password but “wrong” works.)" }
    }

    // MARK: Store plumbing (used by DemoScript)

    /// Changes a thread wherever it lives: on screen or in the store.
    func mutate(_ id: String, _ body: (inout ThreadScreenState) -> Void) {
        if var t = thread, t.id == id {
            change(&t, body)
            thread = t
        } else if var t = store[id] {
            change(&t, body)
            store[id] = t
        }
    }

    private func change(_ t: inout ThreadScreenState, _ body: (inout ThreadScreenState) -> Void) {
        let pausesAt = t.power.pausesAt
        body(&t)
        settlePower(&t)
        if let deadline = t.power.pausesAt, deadline != pausesAt { pauseWhenIdle(t.id, at: deadline) }
    }

    func updateRow(_ id: String, _ body: (inout ThreadRowState) -> Void) {
        guard var r = rows[id] else { return }
        body(&r)
        rows[id] = r
        rebuildLists()
    }

    private func rebuildLists() {
        let list = order.compactMap { rows[$0] }
        sidebar.rows = list
        newThread.recent = Array(list.filter { $0.id != sidebar.selectedID }.prefix(3))
    }

    private func commitOpenThread() {
        if let t = thread { store[t.id] = t }
    }

    func select(_ id: String) {
        guard store[id] != nil || thread?.id == id else { return }
        commitOpenThread()
        thread = store[id]
        sidebar.selectedID = id
        if rows[id]?.unread == true { rows[id]?.unread = false }
        rebuildLists()
    }

    private func showNewThread() {
        commitOpenThread()
        thread = nil
        sidebar.selectedID = nil
        rebuildLists()
    }

    private func remove(_ id: String, toast text: String) {
        scripts[id]?.stop()
        scripts[id] = nil
        if thread?.id == id { thread = nil; sidebar.selectedID = nil }
        store[id] = nil
        rows[id] = nil
        sidebar.setPinned(id, false)
        order.removeAll { $0 == id }
        rebuildLists()
        toast = ToastState(text: text)
    }

    // MARK: The scripted demo

    private func startDemo(text: String, repo: RepoChoice?, branch: String? = nil,
                           model: ThreadModelState = SampleData.model(), jumpTo phase: DemoScript.Phase) {
        counter += 1
        let id = "demo-\(counter)"
        let repoName = repo?.fullName ?? "northwind/checkout-web"
        let title = text.count > 48 ? String(text.prefix(46)) + "…" : text
        let t = ThreadScreenState(
            id: id, title: title,
            tone: .agent,
            machine: MachineState(title: "webkit-runner", subtitle: "Ubuntu 24.04 · 4 vCPU · 1280×800", status: .starting, detail: nil),
            power: MachinePowerState(phase: .starting, cost: "$0.02", repo: repoName),
            entries: [], status: nil, pendingApproval: nil, turnOpen: true,
            connection: .live, isLoadingOlder: false, hasOlder: false, model: model
        )
        commitOpenThread()
        store[id] = t
        rows[id] = ThreadRowState(id: id, title: title, subtitle: "Starting…", mark: .boot, unread: false, group: .running)
        order.insert(id, at: 0)
        thread = t
        sidebar.selectedID = id
        rebuildLists()

        let script = DemoScript(model: self, threadID: id, userText: text, repo: repoName)
        scripts[id] = script
        script.start(jumpTo: phase)
    }

    // MARK: Thread actions

    private func send(_ text: String, mode: SendMode) {
        guard let t = thread else { return }
        if let script = scripts[t.id], !script.finished {
            script.received(text: text, mode: mode)
            return
        }
        // Any other thread: a short turn that answers.
        let id = t.id
        let msgID = "m-\(UUID().uuidString.prefix(6))"
        let replyID = "a-\(UUID().uuidString.prefix(6))"
        let start = Date.now
        let asleep = t.machine.status.isOff || t.machine.status == .failed
        mutate(id) { t in
            t.entries.append(.userMessage(UserMessageState(id: msgID, text: text, isSteer: t.turnOpen && mode == .steer,
                                                           fate: asleep ? .waitingForWake : .waiting)))
            t.status = asleep
                ? ThreadStatusState(tone: .agent, mark: .boot, text: "Starting…", since: nil)
                : ThreadStatusState(tone: .agent, mark: .work, text: "Working", since: start)
            t.tone = .agent
            t.machine.status = asleep ? .starting : .agentDriving
            t.turnOpen = true
        }
        updateRow(id) { $0.group = .running; $0.mark = asleep ? .boot : .work; $0.subtitle = asleep ? "Starting…" : "Working · now" }
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(asleep ? 2.2 : 0.8))
            guard let self else { return }
            self.mutate(id) { t in
                t.entries = t.entries.map { e in
                    if case .userMessage(var m) = e, m.id == msgID { m.fate = .taken; return .userMessage(m) }
                    return e
                }
                t.status = ThreadStatusState(tone: .agent, mark: .think, text: "Thinking", since: start)
                t.machine.status = .agentDriving
                t.entries.append(.reasoning(ReasoningState(id: "r-\(msgID)", text: "", streaming: true)))
            }
            try? await Task.sleep(for: .seconds(1.2))
            let reply = "Got it. I'll fold that into the next step."
            self.mutate(id) { t in
                t.entries = t.entries.map { e in
                    if case .reasoning(var r) = e, r.id == "r-\(msgID)" {
                        r.streaming = false; r.text = "The user wants a follow-up; keep the current branch."; r.durationText = "1s"
                        return .reasoning(r)
                    }
                    return e
                }
                t.entries.append(.agentText(AgentTextState(id: replyID, text: "", streaming: true)))
            }
            var n = 0
            while n < reply.count {
                n = min(reply.count, n + 3)
                let partial = String(reply.prefix(n))
                self.mutate(id) { t in
                    if let i = t.entries.firstIndex(where: { $0.id == "text:\(replyID)" }) {
                        t.entries[i] = .agentText(AgentTextState(id: replyID, text: partial, streaming: n < reply.count))
                    }
                }
                try? await Task.sleep(for: .milliseconds(40))
            }
            self.mutate(id) { t in
                t.entries.append(.turnEnd(TurnEndState(id: "end-\(msgID)", outcome: .completed, detail: "\(Int(Date.now.timeIntervalSince(start)))s · $0.02")))
                t.status = ThreadStatusState(tone: .done, mark: .done, text: "Done", since: nil)
                t.tone = .done
                t.turnOpen = false
            }
            self.updateRow(id) { $0.group = .earlier; $0.mark = .rest; $0.subtitle = "Answered · now" }
        }
    }

    private func abort() {
        guard let t = thread else { return }
        if let script = scripts[t.id], !script.finished {
            script.stop()
        } else {
            mutate(t.id) { t in
                t.entries = t.entries.map { e in
                    switch e {
                    case .steps(var s):
                        s.steps = s.steps.map { var st = $0; if st.status == .running { st.status = .interrupted }; return st }
                        return .steps(s)
                    case .userMessage(var m) where m.fate == .waiting:
                        m.fate = .cancelled(reason: "you stopped the turn")
                        return .userMessage(m)
                    default:
                        return e
                    }
                }
                t.machine.status = .agentDriving
                t.machine.detail = nil
                t.entries.append(.turnEnd(TurnEndState(id: "end-stop-\(UUID().uuidString.prefix(4))", outcome: .stopped(reason: "Stopped by you"), detail: nil)))
                t.status = ThreadStatusState(tone: .idle, mark: .stop, text: "Stopped", since: nil)
                t.turnOpen = false
                t.tone = .idle
            }
            updateRow(t.id) { $0.group = .earlier; $0.mark = .rest; $0.subtitle = "Stopped by you · now" }
        }
        toast = ToastState(text: "Stopped the agent")
    }

    // MARK: The machine's power, as the server's patches would move it

    /// A turn keeps the machine on; the idle time after one counts down
    /// to a pause (Settings' "Pause when idle for"). Paused and shut down
    /// are the demo's to set.
    private func settlePower(_ t: inout ThreadScreenState) {
        var power = t.power
        power.turnOpen = t.turnOpen
        switch t.machine.status {
        case .starting: power.phase = .starting
        case .waitingForMachine: power.phase = .waitingForMachine
        case .failed: power.phase = .failed
        case .paused, .shutDown: return
        case .agentDriving, .userInControl:
            if power.phase == .pausing { break }
            power.phase = t.turnOpen && t.pendingApproval == nil ? .working : .running
            power.shutsDownAt = nil
            power.shutsDownAfterSecs = settings.values?.warmToColdSecs
            if t.turnOpen {
                power.pausesAt = nil
            } else if power.pausesAt == nil {
                power.pausesAt = .now.addingTimeInterval(TimeInterval(settings.values?.idleToWarmSecs ?? 300))
            }
        }
        t.power = power
    }

    private func pauseWhenIdle(_ id: String, at deadline: Date) {
        Task { [weak self] in
            // The server's patch lands a moment after the deadline.
            try? await Task.sleep(for: .seconds(deadline.timeIntervalSinceNow + 2))
            guard let self, self.power(of: id)?.pausesAt == deadline else { return }
            self.pauseMachine(id)
        }
    }

    private func power(of id: String) -> MachinePowerState? {
        state(of: id)?.power
    }

    /// A thread as it stands, on screen or in the store.
    func state(of id: String) -> ThreadScreenState? {
        thread?.id == id ? thread : store[id]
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
        mutate(id) { t in
            t.power.phase = .pausing
            t.power.pausesAt = nil
        }
        updateRow(id) { $0.subtitle = "Pausing · now" }
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            guard let self, self.power(of: id)?.phase == .pausing else { return }
            let shutsDownAfter = TimeInterval(self.settings.values?.warmToColdSecs ?? 259_200)
            self.mutate(id) { t in
                t.machine.status = .paused
                t.power.phase = .paused
                t.power.shutsDownAt = .now.addingTimeInterval(shutsDownAfter)
                t.entries.append(.quiet(QuietState(id: "paused-\(UUID().uuidString.prefix(6))", text: "Machine paused", mono: false)))
                t.status = ThreadStatusState(tone: .idle, mark: .rest, text: "Paused", since: nil)
                t.tone = .idle
            }
            self.updateRow(id) { $0.group = .earlier; $0.mark = .rest; $0.subtitle = "Paused · now" }
        }
    }

    private func decide(_ approvalID: String, approve: Bool) {
        guard let t = thread else { return }
        if let script = scripts[t.id], approvalID == DemoScript.approvalID {
            script.decide(approve: approve)
            toast = ToastState(text: approve ? "Approved" : "Denied")
            return
        }
        let id = t.id
        mutate(id) { t in
            t.entries = t.entries.map { e in
                if case .approval(var a) = e, a.id == approvalID {
                    a.resolution = approve ? .approved : .denied
                    return .approval(a)
                }
                return e
            }
            t.pendingApproval = nil
            t.status = ThreadStatusState(tone: .agent, mark: .work, text: "Working", since: .now)
            t.tone = .agent
        }
        updateRow(id) { $0.group = .running; $0.mark = .work; $0.subtitle = "Working · now" }
        toast = ToastState(text: approve ? "Approved" : "Denied")
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            self?.mutate(id) { t in
                t.entries.append(.agentText(AgentTextState(
                    id: "after-\(approvalID)",
                    text: approve ? "Ran it: **18,112** events requeued; the worker is draining them now." : "Okay, I won't run it. The retry change is ready without the backfill.",
                    streaming: false
                )))
                t.entries.append(.turnEnd(TurnEndState(id: "end-\(approvalID)", outcome: .completed, detail: "2m 10s · $0.19")))
                t.status = ThreadStatusState(tone: .done, mark: .done, text: "Done", since: nil)
                t.tone = .done
                t.turnOpen = false
            }
            self?.updateRow(id) { $0.group = .earlier; $0.mark = .rest; $0.subtitle = "Done · now" }
        }
    }

    private func openArtifact(_ id: String) {
        var title = "Artifact"
        var isVideo = false
        for t in [thread].compactMap({ $0 }) + Array(store.values) {
            for case .artifact(let a) in t.entries where a.id == id {
                title = a.title
                isVideo = a.kind == .video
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
        guard let t = thread, t.hasOlder, !t.isLoadingOlder else { return }
        let id = t.id
        mutate(id) { $0.isLoadingOlder = true }
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(1))
            self?.mutate(id) { t in
                t.entries.insert(contentsOf: SampleData.olderNode22(), at: 0)
                t.isLoadingOlder = false
                t.hasOlder = false
            }
        }
    }
}
