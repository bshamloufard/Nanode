import SwiftUI

/// The two buttons over a thread, with room between them for the glass that
/// says what is going on (`HeaderPanel`).
struct ThreadHeader: View, Equatable {
    let page: ThreadPage
    let openSidebar: () -> Void
    let openMachine: (MachineRow?) -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// `page` is watched by itself, and the closures are stable in effect.
    nonisolated static func == (a: ThreadHeader, b: ThreadHeader) -> Bool { true }

    var body: some View {
        HStack(spacing: Spacing.s) {
            IconButton(label: "Threads", action: openSidebar) { MenuGlyph() }
            HeaderCap.room.frame(maxWidth: .infinity)
            MachineMenu(open: openMachine)
        }
        .headerInsets()
        .modifier(GivesWay(open: page.isTold ? 1 : 0))
        .animation(reduceMotion ? nil : .spring(Motion.grow), value: page.isTold)
        .allowsHitTesting(!page.isTold)
    }
}

/// Gone in the first half of the way.
private struct GivesWay: ViewModifier, Animatable {
    var open: CGFloat

    var animatableData: CGFloat {
        get { open }
        set { open = newValue }
    }

    func body(content: Content) -> some View { content.opacity(1 - open.ramp(0, 0.5)) }
}

// MARK: - The glass

/// The one place that says what is going on: in the header the line, the
/// title and the kind of work, and grown into a panel all that the run has
/// come to.
struct HeaderPanel: View, Equatable {
    let state: ThreadScreenState
    let page: ThreadPage
    let isOpen: Bool
    let openTask: (_ taskID: String) -> Void
    let loadOlder: () -> Void

    /// What it holds, laid out: it opens once that is known.
    @State private var height: CGFloat = 0
    @State private var capHeight = Layout.tapTarget
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// What the turn is doing changes with every word of output. Closed, it
    /// says only what sort of thing that is.
    nonisolated static func == (a: HeaderPanel, b: HeaderPanel) -> Bool {
        if a.isOpen || b.isOpen { return a.isOpen == b.isOpen && a.state == b.state }
        return a.state.title == b.state.title && a.cap == b.cap && a.state.power == b.state.power
            && a.state.pendingApproval?.id == b.state.pendingApproval?.id
    }

    var body: some View {
        let isUp = isOpen && height > 0
        Paced(value: cap, pace: HeaderCap.pace) { cap in
            GeometryReader { space in
                GrowingGlass(
                    open: isUp ? 1 : 0, height: min(height, space.size.height), capHeight: capHeight,
                    isOpen: isOpen, room: space.size.width, cap: cap, hint: hint, tap: tap
                ) {
                    PanelContent(state: state, page: page, openTask: openTask, close: close, loadOlder: loadOlder)
                        .onGeometryChange(for: CGFloat.self, of: \.size.height) { height = $0 }
                } title: {
                    HeaderCap.Words(title: state.title, cap: cap, only: page.only?.sort, power: state.power)
                }
                .frame(maxWidth: .infinity)
            }
        }
        .background(alignment: .top) {
            HeaderCap.room.onGeometryChange(for: CGFloat.self, of: \.size.height) { capHeight = $0 }
        }
        .animation(reduceMotion ? nil : .spring(Motion.grow), value: isUp)
        .animation(reduceMotion ? nil : .spring(Motion.grow), value: height)
        .accessibilityAddTraits(isOpen ? .isModal : [])
        .accessibilityAction(.escape, close)
    }

    nonisolated private var cap: HeaderCap { HeaderCap(state) }

    /// A question waits further down than the page is.
    private var needsReader: Bool { state.pendingApproval != nil && !page.follows }

    private var hint: String {
        isOpen ? "Closes this" : needsReader ? "Goes to the question" : "Shows what the run has come to"
    }

    private func tap() {
        if isOpen { close() } else if needsReader { page.goToEnd(still: reduceMotion) } else { page.isTold = true }
    }

    private func close() { page.isTold = false }
}

/// The thread behind the open panel. The composer over it stays as it is,
/// with Stop in reach.
struct HeaderMist: View {
    let page: ThreadPage
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Mist(open: page.isTold ? 1 : 0)
            .ignoresSafeArea()
            .animation(reduceMotion ? nil : .spring(Motion.grow), value: page.isTold)
            // The blur lets touches through, to a thread nobody can read.
            .overlay { Color.clear.contentShape(.rect).onTapGesture { page.isTold = false } }
            .allowsHitTesting(page.isTold)
            .accessibilityHidden(true)
    }
}

// MARK: - Closed

/// What the header says: the line, and the words under the title.
nonisolated struct HeaderCap: Equatable {
    var threadID: String
    var mark: StatusMarkState
    var helpers = 0
    /// Nil while the machine's own say it, which may count down.
    var words: String?

    init(_ state: ThreadScreenState) {
        threadID = state.id
        switch state.connection {
        case .offline: (mark, words) = (.offline, "Offline")
        case .connecting: (mark, words) = (.boot, "Connecting…")
        case .live:
            mark = state.status?.mark ?? state.power.mark
            helpers = state.status?.helpers ?? 0
            words = state.status?.kind
        }
    }

    /// Steps come and go in a blink. A kind of work is told once it has
    /// lasted a little, and then stays long enough to be read; a question
    /// and an end are told at once.
    @MainActor static func pace(_ shown: HeaderCap, _ next: HeaderCap) -> Pace {
        guard shown.threadID == next.threadID, shown.mark.isWork, next.mark.isWork else { return .atOnce }
        return Pace(stay: .seconds(2), settle: .milliseconds(500))
    }

    /// As tall as the header's words are at the reader's text size.
    @MainActor static var room: some View {
        VStack(spacing: 0) {
            HeaderTitle(title: " ")
            HeaderWords { _ in " " }
        }
        .padding(.vertical, Spacing.xs)
        .frame(minHeight: Layout.tapTarget)
        .hidden()
    }

    struct Words: View {
        let title: String
        let cap: HeaderCap
        let only: WorkSort?
        let power: MachinePowerState

        var body: some View {
            VStack(alignment: .leading, spacing: 0) {
                HeaderTitle(title: title)
                if let only {
                    HeaderWords { _ in only.shown }
                } else {
                    HeaderWords(
                        text: { cap.words ?? power.headline(now: $0) }, counts: cap.words == nil && power.counts)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
        }
    }
}
