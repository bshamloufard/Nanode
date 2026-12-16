import SwiftUI

/// What timeline rows can ask for.
struct TimelineHandlers {
    var decide: (_ approvalID: String, _ approve: Bool) -> Void
    var review: (_ approvalID: String) -> Void
    var openArtifact: (_ artifact: ArtifactState) -> Void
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
        let lines = ThreadLine.compose(entries)
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if hasOlder || isLoadingOlder {
                    olderLoader
                }
                ForEach(lines.enumerated(), id: \.element.id) { index, entry in
                    TimelineRow(entry: entry, handlers: handlers)
                        .equatable()
                        // A row spans the scroll view and keeps its margin
                        // inside: the scroll position holds on to a row (so
                        // older entries load in without a jump) by scrolling
                        // to its frame, which lines up its leading edge too.
                        .padding(.horizontal, Layout.edge)
                        .padding(.top, gap(before: index, in: lines))
                        .transition(reduceMotion ? .opacity : .rise)
                }
                if let status, status.isUnderWay {
                    ActivityRow(status: status, openTask: handlers.openTask)
                        .padding(.horizontal, Layout.edge)
                        .padding(.top, Spacing.l)
                        .transition(reduceMotion ? .opacity : .rise)
                }
                ScrollEnd(height: Spacing.xxl)
            }
            .scrollTargetLayout()
            .padding(.top, Spacing.s)
            .animation(Motion.rise(reduced: reduceMotion), value: entries.last?.id)
            .animation(Motion.rise(reduced: reduceMotion), value: status?.isUnderWay)
        }
        .followsEnd(position: $position, following: $pinned, shown: entries)
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.top, for: .alignment)
        .scrollIndicators(.hidden)
        .scrollDismissesKeyboard(.interactively)
    }

    /// Disclosure and task rows already include a full tap target. Keep
    /// related events close, leaving the largest pause for a new request.
    private func gap(before index: Int, in lines: [ThreadLine]) -> CGFloat {
        guard index > 0 else { return 0 }
        let previousLine = lines[index - 1]
        let previous = previousLine.event
        guard let entry = lines[index].event else {
            return previousLine.isWork ? 0 : Spacing.l
        }
        switch entry {
        case .reasoning(let thought) where thought.streaming: return 0
        case .changes(let changes) where changes.files?.isEmpty != false: return 0
        case .userMessage:
            if case .userMessage = previous { return Spacing.s }
            return Spacing.xxl
        case .trigger: return Spacing.xxl
        case .turnEnd, .changes: return Spacing.m
        case .artifact:
            if case .artifact = previous { return Spacing.s }
        case .startedThread:
            if case .startedThread = previous { return Spacing.s }
        default: break
        }
        if lines[index].isWork && previousLine.isWork { return 0 }
        if lines[index].isWork || previousLine.isWork { return Spacing.s }
        return Spacing.xl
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
    let entry: ThreadLine
    let handlers: TimelineHandlers

    nonisolated static func == (a: TimelineRow, b: TimelineRow) -> Bool { a.entry == b.entry }

    var body: some View {
        switch entry {
        case .event(let event): row(event)
        case .work(let sequence):
            StepsCard(sequence: sequence, openTerminal: handlers.openTerminal, openTask: handlers.openTask)
        }
    }

    @ViewBuilder private func row(_ entry: TimelineEntry) -> some View {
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
        case .artifact(let s): ArtifactCard(state: s, open: { handlers.openArtifact(s) })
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

private extension ThreadLine {
    var event: TimelineEntry? {
        if case .event(let entry) = self { return entry }
        return nil
    }

    var isWork: Bool {
        switch self {
        case .work, .event(.agents), .event(.reasoning), .event(.taskMoment): true
        default: false
        }
    }
}
