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
}

/// The timeline. Built for streaming: a lazy stack, stable ids and
/// `Equatable` rows, so an agent message growing 20 times a second lays out
/// only itself. It follows the bottom only while the user is already there.
struct TimelineList: View, Equatable {
    let entries: [TimelineEntry]
    let hasOlder: Bool
    let isLoadingOlder: Bool
    let handlers: TimelineHandlers

    @State private var position = ScrollPosition(idType: String.self)
    @State private var pinned = true
    @State private var atBottom = true
    @State private var openedAtBottom = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    nonisolated static func == (a: TimelineList, b: TimelineList) -> Bool {
        a.entries == b.entries && a.hasOlder == b.hasOlder && a.isLoadingOlder == b.isLoadingOlder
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
            }
            .scrollTargetLayout()
            .padding(.top, Spacing.s)
            .padding(.bottom, Spacing.xxl)
            .animation(Motion.rise(reduced: reduceMotion), value: entries.count)
        }
        .scrollPosition($position)
        .defaultScrollAnchor(.top, for: .alignment)
        .scrollIndicators(.hidden)
        .scrollDismissesKeyboard(.interactively)
        .onScrollGeometryChange(for: Bool.self) { geo in
            geo.contentOffset.y + geo.containerSize.height - geo.contentInsets.bottom
                >= geo.contentSize.height - 40
        } action: { _, isAtBottom in
            atBottom = isAtBottom
            if isAtBottom { pinned = true }
        }
        .onScrollPhaseChange { old, phase in
            // Only the user's own scrolling decides whether to follow the
            // bottom; programmatic scrolls (ours) never unpin it.
            let userPhases: [ScrollPhase] = [.tracking, .interacting, .decelerating]
            if userPhases.contains(phase) || (userPhases.contains(old) && phase == .idle) {
                pinned = atBottom
            }
        }
        .onScrollGeometryChange(for: BottomOffset.self) { geo in
            BottomOffset(
                contentHeight: geo.contentSize.height,
                y: max(-geo.contentInsets.top,
                       geo.contentSize.height - geo.containerSize.height + geo.contentInsets.bottom)
            )
        } action: { old, new in
            // Follow growth to the bottom, at the exact offset: content
            // shorter than the screen stays at the top.
            if !openedAtBottom, new.contentHeight > 0 {
                // Open at the newest entry. (defaultScrollAnchor(.bottom, for:
                // .initialOffset) misplaces content shorter than the screen.)
                openedAtBottom = true
                position.scrollTo(y: new.y)
                return
            }
            guard new.contentHeight > old.contentHeight, pinned else { return }
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.25)) {
                position.scrollTo(y: new.y)
            }
        }
    }

    private struct BottomOffset: Equatable {
        var contentHeight: CGFloat
        var y: CGFloat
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

    nonisolated static func == (a: TimelineRow, b: TimelineRow) -> Bool { a.entry == b.entry }

    var body: some View {
        switch entry {
        case .userMessage(let s): UserBubble(state: s)
        case .trigger(let s): TriggerRow(state: s)
        case .reasoning(let s): ReasoningRow(state: s)
        case .agentText(let s): AgentTextRow(state: s)
        case .steps(let s): StepsCard(state: s, openTerminal: handlers.openTerminal)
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
        case .agents, .taskMoment, .startedThread: EmptyView()
        }
    }
}
