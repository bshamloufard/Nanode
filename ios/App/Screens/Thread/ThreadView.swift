import SwiftUI

/// One thread: the floating header, the timeline, the status pill, the
/// composer, the decision sheet and the machine sheet.
struct ThreadView: View {
    let state: ThreadScreenState
    let actions: ThreadActions
    let workspace: WorkspaceActions
    let tasks: TaskActions
    let openSidebar: () -> Void
    let openMachine: () -> Void
    @Binding var sheetUp: Bool

    @State private var presentedApprovalID: String?
    /// The machine sheet, opened from the header's status line.
    @State private var machineSheetUp = false
    /// A tapped link, shown before it opens outside the app.
    @State private var pendingLink: String?
    /// The user is writing a message: the composer is open on the keyboard.
    @State private var writing = false
    @State private var workspaceMode: WorkspaceMode?
    /// The Tasks sheet, and what it opened on.
    @State private var tasksRoute: TasksRoute?
    /// The subagent whose sheet is up.
    @State private var presentedAgentID: String?
    @Environment(\.openURL) private var systemOpenURL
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
            if case .agents(let card) = entry, let agent = card.agents.first(where: { $0.id == id }) { return agent }
        }
        return nil
    }

    var body: some View {
        ZStack {
            TimelineList(
                entries: state.entries,
                hasOlder: state.hasOlder,
                isLoadingOlder: state.isLoadingOlder,
                handlers: TimelineHandlers(
                    decide: { id, approve in actions.decide(id, approve) },
                    review: { id in present(id) },
                    openArtifact: { artifact in
                        if let link = artifact.link { pendingLink = link.absoluteString } else { actions.openArtifact(artifact.id) }
                    },
                    loadOlder: actions.loadOlder,
                    loadChanges: actions.loadChanges,
                    openChanges: { workspaceMode = .changes },
                    openTerminal: openTerminal,
                    openTask: { tasksRoute = .output(taskID: $0) },
                    openAgent: { presentedAgentID = $0 },
                    openThread: actions.openThread
                )
            )
            .environment(\.openURL, OpenURLAction { url in
                // Text from the agent, tools and CI is data: no link opens by
                // itself. Show the full URL first; open outside the app on tap.
                pendingLink = url.absoluteString
                return .handled
            })
            .safeAreaBar(edge: .top, spacing: 0) {
                VStack(spacing: 0) {
                    header
                    if let origin = state.origin {
                        OriginChip(origin: origin, open: actions.openThread)
                            .padding(.horizontal, Layout.edge)
                            .padding(.top, -Spacing.s)
                            .transition(.opacity)
                    }
                }
            }
            .safeAreaBar(edge: .bottom, spacing: 0) { bottomBar }

            if state.machine.status == .agentDriving && !sheetUp {
                EdgeHint()
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
                    .padding(.trailing, Spacing.xs)
                    .offset(y: -30)
                    .transition(.opacity)
            }
        }
        .bottomSheet(isPresented: presentedApproval != nil, dismiss: dismissSheet) {
            if let approval = presentedApproval {
                DecisionSheet(
                    approval: approval,
                    decide: { approve in
                        actions.decide(approval.id, approve)
                        dismissSheet()
                    },
                    takeOver: {
                        dismissSheet()
                        openMachine()
                    },
                    replyInstead: {
                        dismissSheet()
                        writing = true
                    },
                    dismiss: dismissSheet
                )
            }
        }
        .bottomSheet(isPresented: machineSheetUp, dismiss: dismissMachineSheet) {
            MachineSheet(power: state.power, pause: actions.pause, stopTurn: actions.abort, dismiss: dismissMachineSheet)
        }
        .animation(Motion.tone, value: state.machine.status == .agentDriving)
        // An approval that was already waiting does not spring up when the
        // thread opens; the pill's Review and the card open it.
        .onAppear {
            actions.markRead()
            if let mode = DemoLaunch.takeWorkspaceMode() { workspaceMode = mode }
            if let route = DemoLaunch.takeTasksRoute() { tasksRoute = route }
            if let agentID = DemoLaunch.takeAgentSheet() { presentedAgentID = agentID }
            if DemoLaunch.takeMachineSheet() { presentMachineSheet() }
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
        // The model samples a thread's running tasks only while they are
        // on screen, which is while this thread is and something runs.
        .onChange(of: state.tasks.running.isEmpty, initial: true) { _, none in
            tasks.watch(state.id, !none)
        }
        .onDisappear { tasks.watch(state.id, false) }
        .linkConfirmation($pendingLink) { url in systemOpenURL(url) }
    }

    private func openTerminal(_ id: String) {
        actions.openTerminal(id)
        openMachine()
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

    // MARK: Header

    /// The machine's state under the title; the connection's while it is
    /// not live, as that makes the state stale.
    private var header: some View {
        ScreenHeader(
            title: state.title, subtitle: connectionText,
            subtitleTone: state.connection == .offline ? .failed : nil,
            status: state.connection == .live ? machineStatus : nil
        ) {
            IconButton(label: "Threads", action: openSidebar) { MenuGlyph() }
        } trailing: {
            WorkspaceButton(open: { workspaceMode = $0 }, openTasks: { tasksRoute = .list })
            MachineButton(machine: state.machine, action: openMachine)
        }
    }

    private var connectionText: String? {
        switch state.connection {
        case .live: nil
        case .connecting: "Connecting…"
        case .offline: "Offline"
        }
    }

    private var machineStatus: HeaderStatus {
        let power = state.power
        return HeaderStatus(
            tone: power.tone, pulsing: power.pulsing, text: power.headline(now:), ticks: power.counts,
            hint: "Shows whether the machine is running and what it costs", action: presentMachineSheet)
    }

    // MARK: Pill and composer

    private var bottomBar: some View {
        VStack(spacing: Spacing.s) {
            // Writing, the keyboard has the bottom: the dock steps aside.
            if !writing {
                TaskDock(tasks: state.tasks, open: { tasksRoute = .output(taskID: $0) })
                    // The dock runs to the screen's edges; its chips start
                    // on the bars' own edge.
                    .padding(.horizontal, -Layout.edge)
            }
            if let status = state.status {
                StatusPill(
                    status: status,
                    action: { action in
                        switch action {
                        case .stop, .stopWaiting: actions.abort()
                        case .review: if let id = state.pendingApproval?.id { present(id) }
                        }
                    },
                    openTask: { tasksRoute = .output(taskID: $0) }
                )
                .transition(.opacity.combined(with: .offset(y: Spacing.s)))
            }
            Composer(
                turnOpen: state.turnOpen,
                model: state.model,
                writing: $writing,
                send: { text, mode in actions.send(text, mode) },
                changeModel: { id, effort in actions.changeModel(id, effort) }
            )
        }
        .floatingBarInset(onKeyboard: writing)
        .animation(Motion.arrive(reduced: reduceMotion), value: state.status)
        .animation(Motion.pop(), value: writing)
    }
}

/// The header's workspace button: what is on the thread's machine. Its
/// files, its changes, and the tasks running on it.
private struct WorkspaceButton: View {
    let open: (WorkspaceMode) -> Void
    let openTasks: () -> Void

    var body: some View {
        Menu {
            Button("Files", systemImage: "folder") { open(.files) }
            Button("Changes", systemImage: "plusminus") { open(.changes) }
            Button("Tasks", systemImage: "square.stack.3d.up") { openTasks() }
        } label: {
            Glyph("folder").iconControl(.glass)
        }
        .accessibilityLabel("Workspace")
    }
}

/// The header's machine button: a state dot and a display glyph.
private struct MachineButton: View {
    let machine: MachineState
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: Spacing.s) {
                StatusDot(color: machine.tone.color, pulsing: machine.pulsing)
                    .animation(Motion.tone, value: machine.tone)
                Glyph("display")
            }
            .headerPill()
        }
        .buttonStyle(.press(.icon))
        .accessibilityLabel("Machine, \(machine.statusText)")
    }
}
