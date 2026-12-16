import SwiftUI

/// What timeline rows can ask for.
struct TimelineHandlers {
    var decide: (_ approvalID: String, _ approve: Bool) -> Void
    var review: (_ approvalID: String) -> Void
    /// A stored artifact, in the viewer; a linked one is a link.
    var openArtifact: (_ artifactID: String) -> Void
    var loadOlder: () -> Void
    /// The "Changes" card came on screen.
    var loadChanges: (_ turnEndID: String) -> Void
    /// A tap on the "Changes" card: the whole diff.
    var openChanges: () -> Void
    /// A step's "Open in terminal".
    var openTerminal: (String) -> Void = { _ in }
    /// A task's output: a step's "Open output", a task's line.
    var openTask: (_ taskID: String) -> Void = { _ in }
    /// A row of the Agents card: that agent's steps and result.
    var openAgent: (_ agentID: String) -> Void = { _ in }
    /// A thread this thread's agent started.
    var openThread: (_ threadID: String) -> Void = { _ in }
}

/// The timeline. Built for streaming: a lazy stack, stable ids and
/// `Equatable` rows, so an agent message growing 20 times a second lays out
/// only itself. It follows the bottom only while the user is already there.
struct TimelineList: View, Equatable {
    let entries: [TimelineEntry]
    /// What the thread is doing: the last row while it is under way.
    let status: ThreadStatusState?
    let hasOlder: Bool
    let isLoadingOlder: Bool
    let handlers: TimelineHandlers

    @State private var position = ScrollPosition(idType: String.self)
    @State private var pinned = true
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    nonisolated static func == (a: TimelineList, b: TimelineList) -> Bool {
        a.entries == b.entries && a.status == b.status && a.hasOlder == b.hasOlder
            && a.isLoadingOlder == b.isLoadingOlder
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: Spacing.xl) {
                if hasOlder || isLoadingOlder {
                    olderLoader
                }
                ForEach(entries) { entry in
                    TimelineRow(entry: entry, handlers: handlers)
                        .equatable()
                        // A row spans the scroll view and keeps its margin
                        // inside: the scroll position holds on to a row (so
                        // older entries load in without a jump) by scrolling
                        // to its frame, which lines up its leading edge too.
                        .padding(.horizontal, Layout.edge)
                        .transition(.rise)
                }
                if let status, status.isUnderWay {
                    ActivityRow(status: status, openTask: handlers.openTask)
                        .padding(.horizontal, Layout.edge)
                        .transition(.rise)
                }
                // With the stack's spacing, the room below the last entry.
                ScrollEnd(height: Spacing.xxl - Spacing.xl)
            }
            .scrollTargetLayout()
            .padding(.top, Spacing.s)
            .animation(Motion.rise(reduced: reduceMotion), value: entries.count)
            .animation(Motion.rise(reduced: reduceMotion), value: status?.isUnderWay)
        }
        .followsEnd(position: $position, following: $pinned, shown: entries)
        .defaultScrollAnchor(.top, for: .alignment)
        .scrollIndicators(.hidden)
        .scrollDismissesKeyboard(.interactively)
    }

    private var olderLoader: some View {
        HStack {
            Spacer()
            if isLoadingOlder {
                Spinner().frame(height: Layout.tapTarget)
            } else {
                Button("Load earlier") { handlers.loadOlder() }
                    .buttonStyle(.action(.plain, size: .small))
            }
            Spacer()
        }
        .onAppear {
            if hasOlder && !isLoadingOlder { handlers.loadOlder() }
        }
    }
}

/// One entry. `Equatable` on the entry alone: handlers are stable in effect.
struct TimelineRow: View, Equatable {
    let entry: TimelineEntry
    let handlers: TimelineHandlers
    @Environment(\.openURL) private var openURL

    nonisolated static func == (a: TimelineRow, b: TimelineRow) -> Bool { a.entry == b.entry }

    var body: some View {
        switch entry {
        case .userMessage(let s): UserBubble(state: s)
        case .trigger(let s): TriggerRow(state: s)
        case .reasoning(let s): ReasoningRow(state: s)
        case .agentText(let s): AgentTextRow(state: s)
        case .steps(let s): StepsCard(state: s, openTerminal: handlers.openTerminal, openTask: handlers.openTask)
        case .approval(let s):
            ApprovalCard(
                state: s,
                decide: { approve in handlers.decide(s.id, approve) },
                review: { handlers.review(s.id) }
            )
        case .artifact(let s): 
            ArtifactCard(state: s, open: {
                if let link = s.link { openURL(link) } else { handlers.openArtifact(s.id) }
            })
        case .notice(let s): NoticeRow(state: s)
        case .quiet(let s): QuietRow(state: s)
        case .turnEnd(let s): TurnEndRow(state: s)
        case .changes(let s):
            ChangesCard(state: s, load: { handlers.loadChanges(s.id) }, open: handlers.openChanges)
        case .agents(let s): AgentsCard(state: s, open: handlers.openAgent)
        case .taskMoment(let s): TaskMomentRow(state: s, open: handlers.openTask)
        case .startedThread(let s): StartedThreadCard(state: s, open: handlers.openThread)
        }
    }
}
