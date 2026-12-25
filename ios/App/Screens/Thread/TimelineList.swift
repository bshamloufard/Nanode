import SwiftUI

/// What timeline rows can ask for.
struct TimelineHandlers {
    /// The user would rather write than approve or deny.
    var replyInstead: () -> Void
    /// A stored artifact, in the viewer; a linked one is a link.
    var openArtifact: (_ artifactID: String) -> Void
    var loadOlder: () -> Void
    /// The end of a turn whose diff has not been read came on the page.
    var loadChanges: (_ turnEndID: String) -> Void
    /// A tap on the "Changes" card: the whole diff, at the file that was
    /// tapped or from the top.
    var openChanges: (_ card: ChangesState, _ path: String?) -> Void
    /// A thought or a call, up close.
    var openPart: (_ partID: String) -> Void
    /// A task's output: the step that started it, its line.
    var openTask: (_ taskID: String) -> Void
    /// One of the agents' rows: that agent's steps and result.
    var openAgent: (_ agentID: String) -> Void
    /// A thread this thread's agent started.
    var openThread: (_ threadID: String) -> Void
}

/// The timeline: a thread read as a story, down one column. What the user
/// asked stands on the right, what the agent says is the text of the page,
/// its work is told in a sentence that opens, and the last row is what is
/// happening now.
///
/// Built for streaming: a lazy stack, stable ids and `Equatable` rows, and
/// what grows reads its own words (`WithLiveWords`), so an agent message
/// growing 20 times a second lays out only itself. It follows the bottom
/// only while the user is already there.
struct TimelineList: View, Equatable {
    let entries: [ThreadEntry]
    /// What the thread is doing: a row of its own while it is under way.
    let status: ThreadStatusState?
    let hasOlder: Bool
    let isLoadingOlder: Bool
    @Bindable var page: ThreadPage
    let handlers: TimelineHandlers

    /// The loader has stood above the rows. It keeps its place once there
    /// is nothing left to load, or what is under it would jump.
    @State private var keepsLoader = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    nonisolated static func == (a: TimelineList, b: TimelineList) -> Bool {
        a.entries == b.entries && a.status == b.status && a.hasOlder == b.hasOlder
            && a.isLoadingOlder == b.isLoadingOlder
    }

    var body: some View {
        FollowingScroll(
            following: $page.follows, stride: .page, rises: true, hold: page.hold, rows: entries, id: \.id
        ) { entries, waits in
            let rows = TimelineLayout.rows(Array(entries), status: status, isCut: hasOlder || waits)
            let ids = rows.map(\.id)
            // The earlier ones are asked for before the reader is at the first.
            let early = hasOlder ? ids.prefix(8).last : nil
            // What is happening now stands under the lazy stack. VoiceOver
            // always wants the last row of one, and a stack that has to guess
            // where that is can go on moving it for good: the app hangs.
            let lazy = rows.last?.isNow == true ? rows.count - 1 : rows.count
            VStack(alignment: .leading, spacing: 0) {
                LazyVStack(alignment: .leading, spacing: 0) {
                    if loads || keepsLoader {
                        olderLoader(isBusy: isLoadingOlder || waits)
                    }
                    ForEach(rows[..<lazy]) { row in
                        FoldingRow(row: row, page: page, handlers: handlers).equatable()
                            .scrollRow(row.id)
                            // One that was the last has long been there.
                            .transition(row.isNow ? .identity : .rise)
                            .onAppear { if row.id == early { loadOlder() } }
                    }
                }
                ForEach(rows[lazy...]) { row in
                    FoldingRow(row: row, page: page, handlers: handlers).equatable()
                        .scrollRow(row.id)
                        .transition(.asymmetric(insertion: .rise, removal: .identity))
                        // Read last, as it stands.
                        .accessibilityElement(children: .contain)
                        .accessibilitySortPriority(-1)
                }
                ScrollEnd(height: Spacing.xl)
            }
            .animation(Motion.rise(reduced: reduceMotion), value: ids)
            .animation(Motion.rise(reduced: reduceMotion), value: rows.workParts)
            .onChange(of: rows, initial: true) {
                page.rows = rows
                page.entries = Array(entries)
            }
        }
        .onChange(of: loads && !entries.isEmpty, initial: true) { _, now in
            if now { keepsLoader = true }
        }
        .defaultScrollAnchor(.top, for: .alignment)
        .scrollIndicators(.hidden)
        .scrollDismissesKeyboard(.interactively)
        // Two fingers fold the page, and do not scroll it as well.
        .scrollDisabled(page.isPinched)
        .gesture(PagePinch(page: page, still: reduceMotion))
        // What is out of focus takes no taps: they come here.
        .gesture(TapGesture().onEnded { page.showAll(still: reduceMotion) }, isEnabled: page.only != nil)
        .accessibilityAction(.escape) { page.showAll(still: reduceMotion) }
        .overlay(alignment: .bottom) {
            ZStack {
                if !page.follows {
                    IconButton("arrow.down", label: "Go to the end", surface: .smokedGlass) {
                        page.goToEnd(still: reduceMotion)
                    }
                    .padding(.bottom, Spacing.xs)
                    .transition(.pill(reduced: reduceMotion))
                }
            }
            // Of the arrow alone, and not of the page it stands over.
            .animation(Motion.pop(reduced: reduceMotion), value: page.follows)
        }
    }

    /// There is, or may be, more above the rows.
    private var loads: Bool { hasOlder || isLoadingOlder }

    private func olderLoader(isBusy: Bool) -> some View {
        ZStack {
            if isBusy {
                Spinner()
            } else if hasOlder {
                Button("Load earlier", action: loadOlder)
                    .buttonStyle(.action(.plain, size: .small))
            }
        }
        .frame(maxWidth: .infinity)
        .frame(height: Layout.tapTarget)
        .onAppear(perform: loadOlder)
    }

    private func loadOlder() {
        if hasOlder, !isLoadingOlder { handlers.loadOlder() }
    }
}

/// A row as far open as the thread's length has it, and soft while a
/// question asks for the reader. The list goes through its rows with every
/// event; those that say the same as before are left as they are. The page
/// is watched by itself, and the handlers are stable in effect.
private struct FoldingRow: View, Equatable {
    let row: TimelineRowState
    let page: ThreadPage
    let handlers: TimelineHandlers
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    nonisolated static func == (a: FoldingRow, b: FoldingRow) -> Bool { a.row == b.row && a.page === b.page }

    var body: some View {
        VStack(spacing: 0) {
            if let summary = row.summary {
                part(.summary) { RunSentence(work: summary, toggle: toggleRun) }
            }
            part(.story) { TimelineRow(row: row, page: page, handlers: handlers, toggleRun: toggleRun).equatable() }
            if case .entry(.work(let work)) = row.content {
                part(.steps) { WorkSteps(work: work, folding: page.folding, open: open) }
            }
        }
        .environment(\.onlySort, page.only?.sort)
        .off(page.isOff(row.id) || page.isHushed && !row.asks, takesTaps: !page.isOff(row.id))
    }

    @ViewBuilder
    private func part(_ kind: ThreadPage.Part.Kind, @ViewBuilder content: () -> some View) -> some View {
        if let look = page.look(kind, of: row) {
            Unfold(
                share: look.share, ready: page.folding.isReady, gap: look.gap,
                measured: { page.heights[.init(row: row.id, kind: kind)] = $0 }
            ) {
                content().padding(.horizontal, Layout.edge)
            }
            .soft(1 - look.sharpness)
        }
    }

    private func toggleRun() {
        if let run = row.run { page.folding.toggle(.run(run), at: row.id, still: reduceMotion) }
    }

    /// A beat up close. One that started a task leads to what the task
    /// prints, which is what there is to see.
    private func open(_ beat: WorkBeat) {
        if let task = beat.taskID {
            handlers.openTask(task)
        } else if let part = beat.parts.last {
            handlers.openPart(part.id)
        }
    }
}

private extension TimelineRowState {
    var isNow: Bool {
        if case .now = content { true } else { false }
    }

    /// The edges at which its card goes on.
    var joins: Edge.Set {
        var edges: Edge.Set = []
        if joinsAbove { edges.insert(.top) }
        if joinsBelow { edges.insert(.bottom) }
        return edges
    }

    var asks: Bool {
        if case .entry(.approval(let approval)) = content { approval.resolution == .pending } else { false }
    }
}

private extension Sequence<TimelineRowState> {
    /// How much work there is: a step that is over joins its stretch, and
    /// the row makes room for it.
    var workParts: Int {
        reduce(0) { sum, row in
            if case .entry(.work(let work)) = row.content { return sum + work.parts.count + (work.isLive ? 1 : 0) }
            return sum
        }
    }
}

/// One row. `Equatable` on what it shows alone: handlers are stable in effect.
private struct TimelineRow: View, Equatable {
    let row: TimelineRowState
    let page: ThreadPage
    let handlers: TimelineHandlers
    let toggleRun: () -> Void
    @Environment(\.openURL) private var openURL
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    nonisolated static func == (a: TimelineRow, b: TimelineRow) -> Bool { a.row == b.row }

    var body: some View {
        switch row.content {
        case .now(let state):
            WithLiveWords(isGrowing: state.isGrowing) { words in
                NowRow(
                    state: state.with(words), isOpen: row.run.map { folding.isOpen(.run($0)) }, toggle: toggleRun,
                    openPart: handlers.openPart, openTask: handlers.openTask)
            }
        case .entry(let entry):
            switch entry {
            case .userMessage(let s):
                UserBubble(state: s, isOpen: isOpen(s.id), open: { toggle(s.id) }, hold: { page.held = $0 })
            case .trigger(let s): TriggerRow(state: s, isOpen: isOpen, toggle: toggle, hold: { page.held = $0 })
            case .agentText(let s): WithLiveWords(isGrowing: s.streaming) { AgentTextRow(state: s.with($0)) }
            case .work(let s): WorkSentence(work: s, folding: folding, openTask: handlers.openTask)
            case .approval(let s):
                ApprovalRow(
                    state: s, page: page, isOpen: isOpen(s.id), toggle: { toggle(s.id) },
                    replyInstead: handlers.replyInstead)
            case .artifact(let s):
                ArtifactCard(
                    state: s, joins: row.joins,
                    open: {
                        if let link = s.link { openURL(link) } else { handlers.openArtifact(s.id) }
                    })
            case .notice(let s): NoticeRow(state: s)
            case .landmark(let s): LandmarkRow(state: s, open: handlers.openPart)
            // Its row is the turn's own (`TimelineLayout`).
            case .turnEnd: EmptyView()
            case .changes(let s): ChangesCard(state: s) { handlers.openChanges(s, $0) }
            case .unreadChanges(let turnEndID):
                Color.clear
                    .frame(height: 1)
                    .onAppear { handlers.loadChanges(turnEndID) }
                    // Nothing in it: no stop for VoiceOver. Hidden, it is one.
                    .accessibilityElement(children: .contain)
            case .agents(let s):
                AgentsRow(state: s, isOpen: isOpen(s.id), toggle: { toggle(s.id) }, open: handlers.openAgent)
            case .taskMoment(let s): TaskMomentRow(state: s, open: handlers.openTask)
            case .startedThread(let s): StartedThreadCard(state: s, open: handlers.openThread)
            }
        }
    }

    private var folding: Folding { page.folding }
    private func isOpen(_ id: String) -> Bool { folding.isOpen(.part(id)) }

    /// Unfolds or folds something inside the row, where it stands.
    private func toggle(_ id: String) {
        withAnimation(reduceMotion ? nil : Motion.disclose) {
            folding.toggle(.part(id), at: row.id, still: reduceMotion)
        }
    }
}
