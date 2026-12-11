import SwiftUI

/// One thread: the floating header, which says what the thread is doing,
/// the timeline, the composer, the decision sheet and the machine sheet.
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
                status: state.status,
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
        // thread opens; the status line and the card open it.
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

    /// What the thread is doing, under the title; the connection's state
    /// while it is not live, as that makes it stale.
    private var header: some View {
        ScreenHeader(
            title: state.title, subtitle: connectionText,
            subtitleTone: state.connection == .offline ? .failed : nil,
            status: state.connection == .live ? threadStatus : nil
        ) {
            IconButton(label: "Threads", action: openSidebar) { MenuGlyph() }
        } trailing: {
            MachineMenu(
                openScreen: openMachine, open: { workspaceMode = $0 },
                openTasks: { tasksRoute = .list }, openPower: presentMachineSheet)
        }
    }

    private var connectionText: String? {
        switch state.connection {
        case .live: nil
        case .connecting: "Connecting…"
        case .offline: "Offline"
        }
    }

    /// What the thread is doing, else whether its machine is on. A tap
    /// opens more about it: the decision waiting, the task waited for, or
    /// the machine.
    private var threadStatus: HeaderStatus {
        var line = HeaderStatus(
            mark: .rest, text: state.power.headline(now:), ticks: state.power.counts,
            hint: "Shows whether the machine is running and what it costs", action: presentMachineSheet)
        if let status = state.status {
            line.mark = status.mark
            line.helpers = status.helpers
            line.text = { _ in status.text }
            line.ticks = false
        }
        if let id = state.pendingApproval?.id {
            line.hint = "Opens the decision"
            line.action = { present(id) }
        } else if let taskID = state.status?.taskID {
            line.hint = "Shows the task's output"
            line.action = { tasksRoute = .output(taskID: taskID) }
        }
        return line
    }

    // MARK: Composer

    private var bottomBar: some View {
        VStack(spacing: Spacing.s) {
            // Writing, the keyboard has the bottom: the dock steps aside.
            if !writing {
                TaskDock(tasks: state.tasks, open: { tasksRoute = .output(taskID: $0) })
                    // The dock runs to the screen's edges; its chips start
                    // on the bars' own edge.
                    .padding(.horizontal, -Layout.edge)
            }
            Composer(
                turnOpen: state.turnOpen,
                model: state.model,
                writing: $writing,
                send: { text, mode in actions.send(text, mode) },
                stop: actions.abort,
                changeModel: { id, effort in actions.changeModel(id, effort) }
            )
        }
        .floatingBarInset(onKeyboard: writing)
        .animation(Motion.pop(), value: writing)
    }
}

/// The header's machine button: what is on the thread's machine. Its
/// screen, its files, its changes, the tasks running on it, and whether
/// it is on and what that costs.
private struct MachineMenu: View {
    let openScreen: () -> Void
    let open: (WorkspaceMode) -> Void
    let openTasks: () -> Void
    let openPower: () -> Void

    var body: some View {
        Menu {
            Button("Screen", systemImage: "display", action: openScreen)
            Button("Files", systemImage: "folder") { open(.files) }
            Button("Changes", systemImage: "plusminus") { open(.changes) }
            Button("Tasks", systemImage: "square.stack.3d.up", action: openTasks)
            Divider()
            Button("Power and cost", systemImage: "power", action: openPower)
        } label: {
            Glyph("display").iconControl(.glass)
        }
        .accessibilityLabel("Machine")
    }
}
