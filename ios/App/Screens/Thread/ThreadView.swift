import SwiftUI

/// One thread: the floating header, which says what the thread is doing,
/// the timeline and the composer.
struct ThreadView: View {
    let state: ThreadScreenState
    let actions: ThreadActions
    let tasks: TaskActions
    let openSidebar: () -> Void
    /// The machine's side, where the agent is or at a row, which may have
    /// the whole page.
    let openMachine: (_ row: MachineRow?, _ whole: Bool) -> Void

    @State private var page = ThreadPage()
    /// What a turn had changed, opened from its card.
    @State private var changes: TurnChanges?
    /// The task whose output is up.
    @State private var presentedTask: PresentedTask?
    /// The subagent whose sheet is up.
    @State private var presentedAgentID: String?
    /// The thought or the call whose sheet is up.
    @State private var presentedPartID: String?
    /// The link the Live Activity opened the thread for.
    @State private var askedLink: String?
    @Environment(\.openURL) private var openURL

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
                openChanges: { changes = TurnChanges(card: $0, path: $1) },
                openPart: { presentedPartID = $0 },
                openTask: { presentedTask = PresentedTask(id: $0) },
                openAgent: { presentedAgentID = $0 },
                openThread: actions.openThread
            )
        )
        .confirmsLinks()
        .overlay { HeaderMist(page: page) }
        .safeAreaBar(edge: .top, spacing: 0) {
            VStack(spacing: 0) {
                ThreadHeader(page: page, openSidebar: openSidebar, openMachine: { openMachine($0, false) })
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
                openTask: { presentedTask = PresentedTask(id: $0) },
                send: actions.send, stop: actions.abort, changeModel: actions.changeModel, decide: actions.decide
            )
            .equatable()
        }
        .overlay {
            HeaderPanel(
                state: state, page: page, isOpen: page.isTold,
                openTask: { presentedTask = PresentedTask(id: $0) }, loadOlder: actions.loadOlder
            )
            .equatable()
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
            if let taskID = DemoLaunch.takeTask() { presentedTask = PresentedTask(id: taskID) }
            if let agentID = DemoLaunch.takeAgentSheet() { presentedAgentID = agentID }
        }
        .onChange(of: state.entries.count) { _, _ in actions.markRead() }
        .onChange(of: state.pendingApproval?.id, initial: true) { _, id in page.asked = id }
        .task(id: page.isAsking) { await page.waitForQuestion() }
        .sheet(item: $changes) { ChangesSheet(changes: $0) }
        .sheet(item: $presentedTask) { task in
            TaskSheet(threadID: state.id, taskID: task.id, tasks: state.tasks, actions: tasks)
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
                        presentedTask = PresentedTask(id: id)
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
                        presentedTask = PresentedTask(id: id)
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
        openMachine(.terminal, true)
    }
}

private struct PresentedTask: Identifiable {
    let id: String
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
