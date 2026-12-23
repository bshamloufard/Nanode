import SwiftUI

/// The two buttons over a thread, with room between them for the glass that
/// says what is going on (`HeaderPanel`).
struct ThreadHeader: View, Equatable {
    let page: ThreadPage
    let openSidebar: () -> Void
    let openScreen: () -> Void
    let openPower: () -> Void
    let openWorkspace: (WorkspaceMode) -> Void
    let openTasks: () -> Void
    let openTerminal: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// `page` is watched by itself, and the closures are stable in effect.
    nonisolated static func == (a: ThreadHeader, b: ThreadHeader) -> Bool { true }

    var body: some View {
        HStack(spacing: Spacing.s) {
            IconButton(label: "Threads", action: openSidebar) { MenuGlyph() }
            HeaderCap.room.frame(maxWidth: .infinity)
            MachineMenu(
                openScreen: openScreen, open: openWorkspace,
                openTasks: openTasks, openPower: openPower, openTerminal: openTerminal)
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

    func body(content: Content) -> some View { content.opacity(1 - ramp(0, 0.5, open)) }
}

/// How far `x` is from `start` to `end`.
private func ramp(_ start: CGFloat, _ end: CGFloat, _ x: CGFloat) -> CGFloat {
    min(1, max(0, (x - start) / (end - start)))
}

private func mix(_ from: CGFloat, _ to: CGFloat, _ share: CGFloat) -> CGFloat { from + (to - from) * share }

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

/// The glass on its way from the header to the panel, its line with it.
/// Everything follows `open`, so it can be turned round anywhere.
private struct GrowingGlass<Content: View, Title: View>: View, Animatable {
    var open: CGFloat
    var height: CGFloat
    let capHeight: CGFloat
    let isOpen: Bool
    let room: CGFloat
    let cap: HeaderCap
    let hint: String
    let tap: () -> Void
    @ViewBuilder let content: Content
    @ViewBuilder let title: Title

    var animatableData: AnimatablePair<CGFloat, CGFloat> {
        get { AnimatablePair(open, height) }
        set { (open, height) = (newValue.first, newValue.second) }
    }

    /// From the screen's edge to the glass, closed and open.
    private static var closed: CGFloat { Layout.edge + Layout.tapTarget + Spacing.s }
    private static var opened: CGFloat { 10 }

    var body: some View {
        let inset = mix(Self.closed, Self.opened, open)
        let width = max(0, room - 2 * inset), full = max(0, room - 2 * Self.opened)
        let line = mix(LineSize.header.box.width, LineSize.panel.box.width, open)
        let shape = RoundedRectangle(cornerRadius: mix(capHeight / 2, 36, open), style: .continuous)
        ZStack(alignment: .topLeading) {
            if isOpen || open > 0.02 {
                ScrollView { content }
                    .scrollBounceBehavior(.basedOnSize)
                    .scrollIndicators(.hidden)
                    .frame(width: full, height: height)
                    .soft(1 - ramp(0.42, 0.95, open), blur: 9)
                    .offset(x: (width - full) / 2)
                    .allowsHitTesting(isOpen)
            }
            Button(action: tap) {
                title
                    .padding(.leading, Spacing.s + LineSize.header.box.width + Spacing.s)
                    .padding(.trailing, Spacing.l)
                    .frame(width: max(0, room - 2 * Self.closed), height: capHeight, alignment: .leading)
                    .contentShape(.rect)
            }
            .buttonStyle(.press())
            .soft(ramp(0, 0.4, open), blur: 6)
            .allowsHitTesting(!isOpen)
            // It stays for VoiceOver, to close the panel with.
            .accessibilityHint(hint)
            StatusMark(state: cap.mark, size: .panel, width: line, helpers: cap.helpers, owner: cap.threadID)
                .offset(
                    x: mix(Spacing.s, (width - line) / 2, open),
                    y: mix((capHeight - LineSize.header.box.height) / 2, 20, open))
                .allowsHitTesting(false)
        }
        .frame(width: width, height: mix(capHeight, height, open), alignment: .topLeading)
        .clipShape(shape)
        .navGlass(in: shape, interactive: !isOpen)
        .offset(y: mix(Layout.edgeVertical, Layout.edgeVertical - 5, open))
    }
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

/// Out of focus, as the sidebar has it.
private struct Mist: View, Animatable {
    var open: CGFloat

    var animatableData: CGFloat {
        get { open }
        set { open = newValue }
    }

    var body: some View { Backdrop(open: open) }
}

private struct Backdrop: UIViewRepresentable {
    let open: CGFloat

    func makeUIView(context: Context) -> BackdropView { BackdropView(.even) }
    func updateUIView(_ view: BackdropView, context: Context) { view.progress = min(1, max(0, open)) }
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
                    HeaderWords(text: { cap.words ?? power.headline(now: $0) }, counts: cap.words == nil && power.counts)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
        }
    }
}

// MARK: - Open

private struct PanelContent: View {
    let state: ThreadScreenState
    let page: ThreadPage
    let openTask: (_ taskID: String) -> Void
    let close: () -> Void
    let loadOlder: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// Where the words begin: under the line.
    private static let top: CGFloat = 156

    var body: some View {
        let run = ThreadRun(lastOf: state.entries, hasOlder: state.hasOlder)
        let tally = RunTally(run, words: page.reader.words(of:))
        VStack(spacing: 0) {
            VStack(spacing: Spacing.xxs) {
                headline
                detail(run)
                    .type(.rowTitle, weight: .regular)
                    .monospacedDigit()
                    .foregroundStyle(Palette.textSecondary)
            }
            .multilineTextAlignment(.center)
            .padding(.horizontal, Spacing.m)
            .padding(.bottom, 14)
            ForEach(WorkSort.allCases, id: \.self) { sort in
                TallyRow(
                    sort: sort, count: tally.counts[sort], none: run.isCut ? "not loaded" : run.end == nil ? "not yet" : "nothing",
                    isOn: page.only?.sort == sort
                ) { choose(sort) }
            }
            LengthPicker(page: page)
                .padding(.top, Spacing.m)
        }
        .padding(.top, Self.top)
        .padding([.horizontal, .bottom], Spacing.m)
        .contentShape(.rect)
        .onTapGesture(perform: close)
        // The counts want the whole run.
        .task(id: run.isCut && !state.isLoadingOlder) { if run.isCut, !state.isLoadingOlder { loadOlder() } }
    }

    /// What the thread's last row says: the panel stands over it.
    @ViewBuilder private var headline: some View {
        if state.connection == .live, let status = state.status, status.isUnderWay {
            Paced(value: NowRow.Words(.doing(status, joined: false)), pace: NowRow.Words.pace) { words in
                let title = title(words.text.isEmpty ? status.kind : words.text)
                if let task = status.taskID {
                    Button { openTask(task) } label: { title }
                        .buttonStyle(.press(.row))
                        .accessibilityHint("Shows the task's output")
                } else {
                    title
                }
            }
        } else {
            title(HeaderCap(state).words ?? state.power.word)
        }
    }

    private func title(_ words: String) -> some View {
        ZStack {
            Text(words)
                .type(.sheetTitle, weight: .semibold)
                .foregroundStyle(Palette.text)
                .lineLimit(2)
                .id(words)
                .transition(.words)
        }
        .animation(Motion.refit, value: words)
        .accessibilityAddTraits(.isHeader)
    }

    /// How long it has been going on, what it cost, or when the machine
    /// pauses. Without any of them, or out of touch, its place stays.
    @ViewBuilder private func detail(_ run: ThreadRun) -> some View {
        if state.connection != .live {
            Text(" ")
        } else if let status = state.status {
            if status.isUnderWay, let since = status.since {
                TimelineView(.periodic(from: since, by: 1)) { context in
                    let time = Int64(context.date.timeIntervalSince(since) * 1_000)
                    Text(Formats.elapsed(time).map { "\($0) so far" } ?? " ")
                }
            } else {
                Text(status.isUnderWay ? " " : run.end?.cost ?? " ")
            }
        } else if state.power.counts {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                Text(state.power.pausesValue(now: context.date).map { "Pauses \($0.sentenceMiddle)" } ?? " ")
            }
        } else {
            Text(" ")
        }
    }

    private func choose(_ sort: WorkSort) {
        if page.only?.sort == sort { page.showAll(still: reduceMotion) } else { page.keepOnly(sort, still: reduceMotion) }
        // The tap is seen first.
        Task {
            try? await Task.sleep(for: .milliseconds(140))
            close()
        }
    }
}

/// "Changed", and at the end of its row what that came to.
private struct TallyRow: View {
    let sort: WorkSort
    let count: RunTally.Count?
    let none: String
    let isOn: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 14) {
                Text(sort.name).type(.body)
                Spacer(minLength: 0)
                HStack(spacing: Spacing.xs + Spacing.xxs) {
                    Text(count?.text ?? none)
                        .foregroundStyle(count == nil ? Palette.textFaint : count?.isTrouble == true ? Tone.failed.color : Palette.textSecondary)
                    if let count, count.added > 0 || count.removed > 0 { LineCounts(added: count.added, removed: count.removed) }
                }
                .type(.rowTitle, weight: .regular)
                .monospacedDigit()
                .lineLimit(1)
            }
            .foregroundStyle(count == nil ? Palette.textFaint : Palette.text)
            .padding(.horizontal, 14)
            .frame(minHeight: 46)
            .background(isOn ? Palette.fill : .clear, in: .rect(cornerRadius: 15, style: .continuous))
            .contentShape(.rect)
        }
        .buttonStyle(.press(.row, dimsWhenDisabled: false))
        .disabled(count == nil)
        .accessibilityElement(children: .combine)
        .accessibilityHint(count == nil ? "" : isOn ? "Brings the rest back" : "Keeps only this in focus")
        .accessibilityAddTraits(isOn ? .isSelected : [])
    }
}

/// The three lengths of a thread, and the one it is at: the thumb goes with
/// the thread.
private struct LengthPicker: View {
    let page: ThreadPage
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private static let names = ["Summary", "Story", "Steps"]

    var body: some View {
        HStack(spacing: 0) {
            ForEach(Self.names.indices, id: \.self) { length in
                let isOn = page.folding.length == length
                Button { page.show(length, still: reduceMotion) } label: {
                    Text(Self.names[length])
                        .type(.rowTitle)
                        .foregroundStyle(isOn ? Palette.text : Palette.textSecondary)
                        .lineLimit(1)
                        .minimumScaleFactor(0.7)
                        .frame(maxWidth: .infinity, minHeight: 42)
                        .contentShape(.capsule)
                }
                .buttonStyle(.press(.row))
                .accessibilityAddTraits(isOn ? .isSelected : [])
            }
        }
        .background { Thumb(folding: page.folding, count: Self.names.count) }
        .padding(3)
        .background(.black.opacity(0.28), in: .capsule)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("How much to show")
    }

    private struct Thumb: View {
        let folding: Folding
        let count: Int

        var body: some View {
            GeometryReader { space in
                let width = space.size.width / CGFloat(count)
                Capsule().fill(Palette.fillStrong).frame(width: width).offset(x: width * folding.position)
            }
        }
    }
}

extension WorkSort {
    var name: String {
        switch self {
        case .read: "Read"
        case .changed: "Changed"
        case .checked: "Checked"
        case .asked: "Asked"
        case .shipped: "Shipped"
        }
    }

    /// The header's words while only this is in focus.
    var shown: String { "Showing what it \(name.lowercased())" }
}

extension EnvironmentValues {
    /// The only sort of work that is in focus.
    @Entry var onlySort: WorkSort?
}

/// The header's machine button: what is on the thread's machine. Its
/// screen, its files, its changes, the tasks running on it, whether it is
/// on and what that costs, and, last, a terminal in it.
private struct MachineMenu: View {
    let openScreen: () -> Void
    let open: (WorkspaceMode) -> Void
    let openTasks: () -> Void
    let openPower: () -> Void
    let openTerminal: () -> Void

    var body: some View {
        Menu {
            Button("Screen", systemImage: "display", action: openScreen)
            Button("Files", systemImage: "folder") { open(.files) }
            Button("Changes", systemImage: "plusminus") { open(.changes) }
            Button("Tasks", systemImage: "square.stack.3d.up", action: openTasks)
            Divider()
            Button("Power and cost", systemImage: "power", action: openPower)
            Button("Terminal", systemImage: "terminal", action: openTerminal)
        } label: {
            Glyph("display").iconControl(.glass)
        }
        .accessibilityLabel("Machine")
    }
}
