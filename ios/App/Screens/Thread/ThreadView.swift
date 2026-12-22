import SwiftUI

/// One thread: the floating header, which says what the thread is doing,
/// the timeline, the composer, the decision sheet and the machine sheet.
struct ThreadView: View {
    let state: ThreadScreenState
    let actions: ThreadActions
    let workspace: WorkspaceActions
    let tasks: TaskActions
    /// The terminal sheet. It reads the terminal itself, so the thread is
    /// not drawn again for it.
    let terminal: () -> TerminalSheet
    let openSidebar: () -> Void
    let openMachine: () -> Void
    @Binding var sheetUp: Bool

    @State private var presentedApprovalID: String?
    /// The machine sheet, opened from the header's status line.
    @State private var machineSheetUp = false
    /// The user is writing a message: the composer is open on the keyboard.
    @State private var writing = false
    @State private var workspaceMode: WorkspaceMode?
    @State private var terminalUp = false
    /// The Tasks sheet, and what it opened on.
    @State private var tasksRoute: TasksRoute?
    /// The subagent whose sheet is up.
    @State private var presentedAgentID: String?
    /// The thought or the call whose sheet is up.
    @State private var presentedPartID: String?
    /// The link the Live Activity opened the thread for.
    @State private var askedLink: String?
    @Environment(\.openURL) private var openURL
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// The approval the sheet shows: the pending one, or (once decided) the
    /// same approval as it now stands in the timeline.
    private var presentedApproval: ApprovalState? {
        guard let id = presentedApprovalID else { return nil }
        if let p = state.pendingApproval, p.id == id { return p }
        for entry in state.entries.reversed() {
            if case .approval(let a) = entry, a.id == id { return a }
        }
        return nil
    }

    /// The subagent the sheet shows, as the timeline has it now.
    private var presentedAgent: AgentState? {
        guard let id = presentedAgentID else { return nil }
        for entry in state.entries.reversed() {
            if case .agents(let fanOut) = entry, let agent = fanOut.agents.first(where: { $0.id == id }) { return agent }
        }
        return nil
    }

    /// The work the step sheet pages through, as the timeline has it now.
    private var presentedWork: WorkState? {
        presentedPartID.flatMap(state.work(telling:))
    }

    var body: some View {
        TimelineList(
            entries: state.entries,
            status: state.status,
            hasOlder: state.hasOlder,
            isLoadingOlder: state.isLoadingOlder,
            handlers: TimelineHandlers(
                decide: { id, approve in actions.decide(id, approve) },
                review: { id in present(id) },
                openArtifact: actions.openArtifact,
                loadOlder: actions.loadOlder,
                loadChanges: actions.loadChanges,
                openChanges: { workspaceMode = .turnChanges($0, at: $1) },
                openPart: { presentedPartID = $0 },
                openTask: { tasksRoute = .output(taskID: $0) },
                openAgent: { presentedAgentID = $0 },
                openThread: actions.openThread
            )
        )
        .confirmsLinks()
        .safeAreaBar(edge: .top, spacing: 0) {
            VStack(spacing: 0) {
                ThreadHeader(
                    threadID: state.id, title: state.title, connection: state.connection, status: state.status, power: state.power,
                    pendingApprovalID: state.pendingApproval?.id,
                    openSidebar: openSidebar, openScreen: openMachine, openPower: presentMachineSheet,
                    openWorkspace: { workspaceMode = $0 }, openTasks: { tasksRoute = $0 },
                    openTerminal: { terminalUp = true }, openDecision: present
                )
                .equatable()
                if let origin = state.origin {
                    OriginChip(origin: origin, open: actions.openThread)
                        .padding(.horizontal, Layout.edge)
                        .padding(.top, -Spacing.s)
                        .transition(.opacity)
                }
            }
        }
        .safeAreaBar(edge: .bottom, spacing: 0) {
            ThreadBottomBar(
                tasks: state.tasks, turnOpen: state.turnOpen, model: state.model, writing: $writing,
                openTask: { tasksRoute = .output(taskID: $0) },
                send: actions.send, stop: actions.abort, changeModel: actions.changeModel
            )
            .equatable()
        }
        .bottomSheet(isPresented: presentedApproval != nil, dismiss: dismissSheet) {
            if let approval = presentedApproval {
                DecisionSheet(
                    approval: approval,
                    decide: { approve in
                        actions.decide(approval.id, approve)
                        dismissSheet()
                    },
                    replyInstead: {
                        dismissSheet()
                        writing = true
                    }
                )
            }
        }
        .bottomSheet(isPresented: machineSheetUp, dismiss: dismissMachineSheet) {
            MachineSheet(power: state.power, pause: actions.pause, stopTurn: actions.abort)
        }
        .linkConfirmation($askedLink) { url in openURL(url) }
        .onChange(of: state.arrival, initial: true) { _, arrival in
            switch arrival {
            case .writing: writing = true
            case .link(let url): askedLink = url.absoluteString
            case nil: return
            }
            actions.arrived()
        }
        // An approval that was already waiting does not spring up when the
        // thread opens; the status line and the card open it.
        .onAppear {
            actions.markRead()
            if let mode = DemoLaunch.takeWorkspaceMode() { workspaceMode = mode }
            if let route = DemoLaunch.takeTasksRoute() { tasksRoute = route }
            if let agentID = DemoLaunch.takeAgentSheet() { presentedAgentID = agentID }
            if DemoLaunch.takeMachineSheet() { presentMachineSheet() }
            if DemoLaunch.takeTerminal() { terminalUp = true }
        }
        .onChange(of: state.entries.count) { _, _ in actions.markRead() }
        .onChange(of: state.pendingApproval?.id) { old, new in
            // A decision that arrives while the thread is open springs up.
            if let new, new != old { present(new) }
        }
        .sheet(item: $workspaceMode) { mode in
            WorkspaceSheet(
                threadID: state.id, mode: mode,
                asleep: state.machine.status.isOff || state.machine.status == .failed,
                actions: workspace)
        }
        .sheet(isPresented: $terminalUp) { terminal() }
        .sheet(item: $tasksRoute) { route in
            TasksSheet(threadID: state.id, route: route, tasks: state.tasks, actions: tasks)
        }
        .sheet(isPresented: Binding(get: { presentedAgent != nil }, set: { if !$0 { presentedAgentID = nil } })) {
            if let agent = presentedAgent {
                AgentSheet(
                    agent: agent,
                    openTerminal: { id in
                        presentedAgentID = nil
                        openTerminal(id)
                    },
                    openTask: { id in
                        presentedAgentID = nil
                        tasksRoute = .output(taskID: id)
                    })
            }
        }
        .sheet(isPresented: Binding(get: { presentedWork != nil }, set: { if !$0 { presentedPartID = nil } })) {
            if let work = presentedWork {
                StepSheet(
                    work: work,
                    partID: Binding(get: { presentedPartID ?? "" }, set: { presentedPartID = $0 }),
                    openTerminal: { id in
                        presentedPartID = nil
                        openTerminal(id)
                    },
                    openTask: { id in
                        presentedPartID = nil
                        tasksRoute = .output(taskID: id)
                    })
            }
        }
        // The model samples a thread's running tasks only while they are
        // on screen, which is while this thread is and something runs.
        .onChange(of: state.tasks.running.isEmpty, initial: true) { _, none in
            tasks.watch(state.id, !none)
        }
        .onDisappear { tasks.watch(state.id, false) }
    }

    private func openTerminal(_ id: String) {
        actions.openTerminal(id)
        terminalUp = true
    }

    private func present(_ approvalID: String) {
        withAnimation(Motion.arrive(reduced: reduceMotion)) {
            machineSheetUp = false
            presentedApprovalID = approvalID
            sheetUp = true
        }
    }

    private func presentMachineSheet() {
        withAnimation(Motion.arrive(reduced: reduceMotion)) {
            machineSheetUp = true
            sheetUp = true
        }
    }

    private func dismissMachineSheet() {
        withAnimation(Motion.dismiss(reduced: reduceMotion)) {
            machineSheetUp = false
            sheetUp = false
        }
    }

    private func dismissSheet() {
        withAnimation(Motion.dismiss(reduced: reduceMotion)) {
            presentedApprovalID = nil
            sheetUp = false
        }
    }
}

// The header and the composer stay as they are while the timeline streams:
// each is a view of its own, equal while what it shows is. Their closures
// are stable in effect, as the timeline's handlers are.

/// What the thread is doing, beside the title and under it; the connection's
/// state while it is not live, as that makes it stale.
private struct ThreadHeader: View, Equatable {
    let threadID: String
    let title: String
    let connection: ConnectionState
    let status: ThreadStatusState?
    let power: MachinePowerState
    let pendingApprovalID: String?
    let openSidebar: () -> Void
    let openScreen: () -> Void
    let openPower: () -> Void
    let openWorkspace: (WorkspaceMode) -> Void
    let openTasks: (TasksRoute) -> Void
    let openTerminal: () -> Void
    let openDecision: (_ approvalID: String) -> Void

    /// What the turn is doing changes with every word of output; the
    /// header says only what sort of thing it is.
    nonisolated static func == (a: ThreadHeader, b: ThreadHeader) -> Bool {
        a.threadID == b.threadID && a.title == b.title && a.now == b.now && a.power == b.power
            && a.pendingApprovalID == b.pendingApprovalID && a.status?.taskID == b.status?.taskID
    }

    var body: some View {
        Paced(value: now, pace: Now.pace) { now in
            ScreenHeader(title: title, status: status(now)) {
                IconButton(label: "Threads", action: openSidebar) { MenuGlyph() }
            } trailing: {
                MachineMenu(
                    openScreen: openScreen, open: openWorkspace,
                    openTasks: { openTasks(.list) }, openPower: openPower, openTerminal: openTerminal)
            }
        }
    }

    /// The line and its words.
    nonisolated private struct Now: Equatable {
        var threadID: String
        var mark: StatusMarkState
        var helpers = 0
        /// Nil while the machine's own say it, which may count down.
        var words: String?

        /// Steps come and go in a blink. A kind of work is told once it has
        /// lasted a little, and then stays long enough to be read; a
        /// question and an end are told at once.
        @MainActor static func pace(_ shown: Now, _ next: Now) -> Pace {
            guard shown.threadID == next.threadID, shown.mark.isWork, next.mark.isWork else { return .atOnce }
            return Pace(stay: .seconds(2), settle: .milliseconds(500))
        }
    }

    nonisolated private var now: Now {
        switch connection {
        case .offline: Now(threadID: threadID, mark: .offline, words: "Offline")
        case .connecting: Now(threadID: threadID, mark: .boot, words: "Connecting…")
        case .live:
            if let status {
                Now(threadID: threadID, mark: status.mark, helpers: status.helpers, words: status.kind)
            } else {
                Now(threadID: threadID, mark: power.mark)
            }
        }
    }

    /// A tap opens more about it: the decision waiting, the task waited for,
    /// or the machine.
    private func status(_ now: Now) -> HeaderStatus {
        var line = HeaderStatus(
            mark: now.mark, helpers: now.helpers, owner: threadID,
            text: { now.words ?? power.headline(now: $0) }, ticks: now.words == nil && power.counts)
        guard connection == .live else { return line }
        if let id = pendingApprovalID {
            line.hint = "Opens the decision"
            line.action = { openDecision(id) }
        } else if let taskID = status?.taskID {
            line.hint = "Shows the task's output"
            line.action = { openTasks(.output(taskID: taskID)) }
        } else {
            line.hint = "Shows whether the machine is running and what it costs"
            line.action = openPower
        }
        return line
    }
}

/// The running tasks over the composer.
private struct ThreadBottomBar: View, Equatable {
    let tasks: TasksState
    let turnOpen: Bool
    let model: ThreadModelState?
    @Binding var writing: Bool
    let openTask: (_ taskID: String) -> Void
    let send: (String, SendMode) -> Void
    let stop: () -> Void
    let changeModel: (String, String?) -> Void

    /// `writing` is watched through its binding.
    nonisolated static func == (a: ThreadBottomBar, b: ThreadBottomBar) -> Bool {
        a.tasks == b.tasks && a.turnOpen == b.turnOpen && a.model == b.model
    }

    var body: some View {
        VStack(spacing: Spacing.s) {
            // Writing, the keyboard has the bottom: the dock steps aside.
            if !writing {
                TaskDock(tasks: tasks, open: openTask)
                    // The dock runs to the screen's edges; its chips start
                    // on the bars' own edge.
                    .padding(.horizontal, -Layout.edge)
            }
            Composer(
                turnOpen: turnOpen, model: model, writing: $writing,
                send: send, stop: stop, changeModel: changeModel)
        }
        .floatingBarInset(onKeyboard: writing)
        .animation(Motion.pop(), value: writing)
    }
}

/// The header's machine button: what is on the thread's machine. Its
/// screen, its files, its changes, the tasks running on it, whether it is
/// on and what that costs, and, last, a terminal in it.
private struct MachineMenu: View {
    let openScreen: () -> Void
    let open: (WorkspaceMode) -> Void
    let openTasks: () -> Void
    let openPower: () -> Void
    let openTerminal: () -> Void

    var body: some View {
        Menu {
            Button("Screen", systemImage: "display", action: openScreen)
            Button("Files", systemImage: "folder") { open(.files) }
            Button("Changes", systemImage: "plusminus") { open(.changes) }
            Button("Tasks", systemImage: "square.stack.3d.up", action: openTasks)
            Divider()
            Button("Power and cost", systemImage: "power", action: openPower)
            Button("Terminal", systemImage: "terminal", action: openTerminal)
        } label: {
            Glyph("display").iconControl(.glass)
        }
        .accessibilityLabel("Machine")
    }
}
