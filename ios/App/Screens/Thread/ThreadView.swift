import SwiftUI

/// One thread: the floating header, which says what the thread is doing,
/// the timeline, the composer and the machine sheet.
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

    @State private var page = ThreadPage()
    /// The machine sheet, opened from the machine's menu.
    @State private var machineSheetUp = false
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
            page: page,
            handlers: TimelineHandlers(
                replyInstead: { page.writing = true },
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
        .overlay { HeaderMist(page: page) }
        .safeAreaBar(edge: .top, spacing: 0) {
            VStack(spacing: 0) {
                ThreadHeader(
                    page: page, openSidebar: openSidebar, openScreen: openMachine, openPower: presentMachineSheet,
                    openWorkspace: { workspaceMode = $0 }, openTasks: { tasksRoute = .list },
                    openTerminal: { terminalUp = true }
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
                tasks: state.tasks, turnOpen: state.turnOpen, model: state.model, page: page,
                openTask: { tasksRoute = .output(taskID: $0) },
                send: actions.send, stop: actions.abort, changeModel: actions.changeModel, decide: actions.decide
            )
            .equatable()
        }
        .overlay {
            HeaderPanel(
                state: state, page: page, isOpen: page.isTold,
                openTask: { tasksRoute = .output(taskID: $0) }, loadOlder: actions.loadOlder
            )
            .equatable()
        }
        .bottomSheet(isPresented: machineSheetUp, dismiss: dismissMachineSheet) {
            MachineSheet(power: state.power, pause: actions.pause, stopTurn: actions.abort)
        }
        .linkConfirmation($askedLink) { url in openURL(url) }
        .onChange(of: state.arrival, initial: true) { _, arrival in
            switch arrival {
            case .writing: page.writing = true
            case .link(let url): askedLink = url.absoluteString
            case nil: return
            }
            actions.arrived()
        }
        .onAppear {
            actions.markRead()
            if let mode = DemoLaunch.takeWorkspaceMode() { workspaceMode = mode }
            if let route = DemoLaunch.takeTasksRoute() { tasksRoute = route }
            if let agentID = DemoLaunch.takeAgentSheet() { presentedAgentID = agentID }
            if DemoLaunch.takeMachineSheet() { presentMachineSheet() }
            if DemoLaunch.takeTerminal() { terminalUp = true }
        }
        .onChange(of: state.entries.count) { _, _ in actions.markRead() }
        .onChange(of: state.pendingApproval?.id, initial: true) { _, id in page.asked = id }
        .task(id: page.isAsking) { await page.waitForQuestion() }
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
}

/// The running tasks over the composer. It stays as it is while the
/// timeline streams, equal while what it shows is. Its closures are stable
/// in effect, as the timeline's handlers are.
private struct ThreadBottomBar: View, Equatable {
    let tasks: TasksState
    let turnOpen: Bool
    let model: ThreadModelState?
    @Bindable var page: ThreadPage
    let openTask: (_ taskID: String) -> Void
    let send: (String, SendMode) -> Void
    let stop: () -> Void
    let changeModel: (String, String?) -> Void
    let decide: (_ approvalID: String, _ approve: Bool) -> Void

    /// `page` is watched by itself.
    nonisolated static func == (a: ThreadBottomBar, b: ThreadBottomBar) -> Bool {
        a.tasks == b.tasks && a.turnOpen == b.turnOpen && a.model == b.model
    }

    var body: some View {
        VStack(spacing: Spacing.s) {
            // Writing, the keyboard has the bottom: the dock steps aside.
            if !page.writing {
                TaskDock(tasks: tasks, open: openTask)
                    // The dock runs to the screen's edges; its chips start
                    // on the bars' own edge.
                    .padding(.horizontal, -Layout.edge)
            }
            AnswerBar(answers: answers) {
                Composer(
                    turnOpen: turnOpen, model: model, writing: $page.writing,
                    send: send, stop: stop, changeModel: changeModel)
            }
        }
        .floatingBarInset(onKeyboard: page.writing)
        .animation(Motion.pop(), value: page.writing)
    }

    private var answers: Answers? {
        guard page.canAnswer, let id = page.asked else { return nil }
        return Answers(approvalID: id) { decide(id, $0) }
    }
}
