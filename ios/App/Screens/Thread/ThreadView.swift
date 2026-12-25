import SwiftUI

/// One thread: the floating header, which says what the thread is doing,
/// the timeline and the composer.
struct ThreadView: View {
    let state: ThreadScreenState
    let actions: ThreadActions
    let tasks: TaskActions
    let openSidebar: () -> Void
    /// The machine's side, at its screen or at a row, which may have
    /// the whole page.
    let openMachine: (_ row: MachineRow?, _ whole: Bool) -> Void

    @State private var page = ThreadPage()
    /// What is up over the thread.
    @State private var sheet: ThreadSheet?
    /// The link the Live Activity opened the thread for.
    @State private var askedLink: String?
    @Environment(\.openURL) private var openURL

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
                openChanges: { sheet = .changes(TurnChanges(card: $0, path: $1)) },
                openPart: { sheet = .step($0) },
                openTask: { sheet = .task($0) },
                openAgent: { sheet = .agent($0) },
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
                openTask: { sheet = .task($0) },
                send: actions.send, stop: actions.abort, changeModel: actions.changeModel, decide: actions.decide
            )
            .equatable()
        }
        .overlay {
            HeaderPanel(
                state: state, page: page, isOpen: page.isTold,
                openTask: { sheet = .task($0) }, loadOlder: actions.loadOlder
            )
            .equatable()
        }
        .overlay {
            if let held = page.held { HeldMessageView(held: held) { page.held = nil } }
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
            if let taskID = DemoLaunch.takeTask() { sheet = .task(taskID) }
            if let agentID = DemoLaunch.takeAgentSheet() { sheet = .agent(agentID) }
        }
        .onChange(of: state.entries.count) { _, _ in actions.markRead() }
        .onChange(of: state.pendingApproval?.id, initial: true) { _, id in page.asked = id }
        .task(id: page.isAsking) { await page.waitForQuestion() }
        .glassSheet($sheet) { page(of: $0) }
        // The model samples a thread's running tasks only while they are
        // on screen, which is while this thread is and something runs.
        .onChange(of: state.tasks.running.isEmpty, initial: true) { _, none in
            tasks.watch(state.id, !none)
        }
        .onDisappear { tasks.watch(state.id, false) }
    }

    /// A sheet's page, as the timeline has what it shows now.
    @ViewBuilder
    private func page(of sheet: ThreadSheet) -> some View {
        switch sheet {
        case .changes(let changes): ChangesSheet(changes: changes)
        case .task(let id): TaskSheet(threadID: state.id, taskID: id, tasks: state.tasks, actions: tasks)
        case .agent(let id):
            if let agent = state.agent(id) {
                WithLiveWords { words in
                    AgentSheet(
                        agent: agent.with(words), openTerminal: openTerminal, openTask: { self.sheet = .task($0) })
                }
            }
        case .step(let part):
            if let work = state.work(telling: part) {
                WithLiveWords { words in
                    StepSheet(
                        work: work.with(words), partID: Binding(get: { part }, set: { self.sheet = .step($0) }),
                        openTerminal: openTerminal, openTask: { self.sheet = .task($0) })
                }
            }
        }
    }

    private func openTerminal(_ id: String) {
        sheet = nil
        actions.openTerminal(id)
        openMachine(.terminal, true)
    }
}

/// What opens over a thread.
private enum ThreadSheet: Identifiable {
    /// What a turn had changed, opened from its card.
    case changes(TurnChanges)
    /// A task's output.
    case task(String)
    /// A helper's steps.
    case agent(String)
    /// A thought or a call. Its pages turn, and it stays one sheet.
    case step(String)

    var id: String {
        switch self {
        case .changes(let changes): "changes \(changes.id)"
        case .task(let id): "task \(id)"
        case .agent(let id): "agent \(id)"
        case .step: "step"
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
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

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
        .animation(Motion.pop(reduced: reduceMotion), value: page.writing)
    }

    private var answers: Answers? {
        guard page.canAnswer, let id = page.asked else { return nil }
        return Answers(approvalID: id) { decide(id, $0) }
    }
}
