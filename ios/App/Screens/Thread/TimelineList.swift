import SwiftUI

/// What timeline rows can ask for.
struct TimelineHandlers {
    var decide: (_ approvalID: String, _ approve: Bool) -> Void
    var review: (_ approvalID: String) -> Void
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
/// Built for streaming: a lazy stack, stable ids and `Equatable` rows, so
/// an agent message growing 20 times a second lays out only itself. It
/// follows the bottom only while the user is already there.
struct TimelineList: View, Equatable {
    let entries: [TimelineEntry]
    /// What the thread is doing: a row of its own while it is under way.
    let status: ThreadStatusState?
    let hasOlder: Bool
    let isLoadingOlder: Bool
    let handlers: TimelineHandlers

    @State private var pinned = true
    /// The loader has stood above the rows. It keeps its place once there
    /// is nothing left to load, or what is under it would jump.
    @State private var keepsLoader = false
    /// What the reader has unfolded: work, helpers, long words.
    @State private var opened: Set<String> = []
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    nonisolated static func == (a: TimelineList, b: TimelineList) -> Bool {
        a.entries == b.entries && a.status == b.status && a.hasOlder == b.hasOlder
            && a.isLoadingOlder == b.isLoadingOlder
    }

    var body: some View {
        FollowingScroll(following: $pinned, stride: .page, rises: true, rows: entries, id: \.id) { entries, waits in
            let rows = TimelineLayout.rows(Array(entries), status: status)
            let ids = rows.map(\.id)
            // The earlier ones are asked for before the reader is at the first.
            let early = hasOlder ? ids.prefix(8).last : nil
            LazyVStack(alignment: .leading, spacing: 0) {
                if loads || keepsLoader {
                    olderLoader(isBusy: isLoadingOlder || waits)
                }
                ForEach(rows) { row in
                    TimelineRow(row: row, opened: row.unfolds ? opened : [], handlers: handlers, toggle: toggle)
                        .equatable()
                        .padding(.horizontal, Layout.edge)
                        .padding(.top, row.gap)
                        .scrollRow(row.id)
                        .transition(.rise)
                        .onAppear { if row.id == early { loadOlder() } }
                }
                ScrollEnd(height: Spacing.xl)
            }
            .animation(Motion.rise(reduced: reduceMotion), value: ids)
            .animation(Motion.rise(reduced: reduceMotion), value: rows.workParts)
        }
        .onChange(of: loads && !entries.isEmpty, initial: true) { _, now in
            if now { keepsLoader = true }
        }
        .defaultScrollAnchor(.top, for: .alignment)
        .scrollIndicators(.hidden)
        .scrollDismissesKeyboard(.interactively)
        .overlay(alignment: .bottom) {
            if !pinned {
                NowPill(status: status) { pinned = true }
                    .padding(.bottom, Spacing.xs)
                    .transition(.opacity.combined(with: .offset(y: Spacing.s)))
            }
        }
        .animation(Motion.pop(reduced: reduceMotion), value: pinned)
    }

    /// Unfolds or folds something where it stands: the reader is looking at
    /// it, so the page stops following its end.
    private func toggle(_ id: String) {
        pinned = false
        withAnimation(reduceMotion ? nil : Motion.disclose) {
            if opened.remove(id) == nil { opened.insert(id) }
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

private extension TimelineRowState {
    /// The edges at which its card goes on.
    var joins: Edge.Set {
        var edges: Edge.Set = []
        if joinsAbove { edges.insert(.top) }
        if joinsBelow { edges.insert(.bottom) }
        return edges
    }

    /// It has something inside that the reader can unfold.
    var unfolds: Bool {
        switch content {
        case .entry(.work), .entry(.agents), .entry(.userMessage), .entry(.trigger): true
        default: false
        }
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
    let opened: Set<String>
    let handlers: TimelineHandlers
    let toggle: (_ id: String) -> Void
    @Environment(\.openURL) private var openURL

    nonisolated static func == (a: TimelineRow, b: TimelineRow) -> Bool { a.row == b.row && a.opened == b.opened }

    var body: some View {
        switch row.content {
        case .now(let state):
            NowRow(state: state, openPart: handlers.openPart, openTask: handlers.openTask)
        case .entry(let entry):
            switch entry {
            case .userMessage(let s): UserBubble(state: s, isOpen: opened.contains(s.id)) { toggle(s.id) }
            case .trigger(let s): TriggerRow(state: s, opened: opened, toggle: toggle)
            case .agentText(let s): AgentTextRow(state: s)
            case .work(let s): WorkRow(work: s, opened: opened, toggle: toggle, open: open)
            case .approval(let s):
                ApprovalRow(
                    state: s,
                    decide: { approve in handlers.decide(s.id, approve) },
                    review: { handlers.review(s.id) }
                )
            case .artifact(let s):
                ArtifactCard(state: s, joins: row.joins, open: {
                    if let link = s.link { openURL(link) } else { handlers.openArtifact(s.id) }
                })
            case .notice(let s): NoticeRow(state: s)
            case .landmark(let s): LandmarkRow(state: s, open: handlers.openPart)
            case .turnEnd(let s): NowRow(state: .ended(s), openPart: handlers.openPart, openTask: handlers.openTask)
            case .changes(let s): ChangesCard(state: s) { handlers.openChanges(s, $0) }
            case .unreadChanges(let turnEndID):
                Color.clear
                    .frame(height: 1)
                    .onAppear { handlers.loadChanges(turnEndID) }
                    .accessibilityHidden(true)
            case .agents(let s): AgentsRow(state: s, opened: opened, toggle: toggle, open: handlers.openAgent)
            case .taskMoment(let s): TaskMomentRow(state: s, open: handlers.openTask)
            case .startedThread(let s): StartedThreadCard(state: s, open: handlers.openThread)
            }
        }
    }

    /// A beat up close. One that started a task leads to what the task
    /// prints, which is what there is to see.
    private func open(_ beat: WorkBeat) {
        guard let part = beat.parts.last else { return }
        if case .step(let step) = part, let taskID = step.taskID, beat.parts.count == 1 {
            handlers.openTask(taskID)
        } else {
            handlers.openPart(part.id)
        }
    }
}
