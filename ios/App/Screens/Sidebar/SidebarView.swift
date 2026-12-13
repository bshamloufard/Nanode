import SwiftUI

/// The thread list: the connectors the agent works with, three groups
/// (Needs you, Running, Earlier) of one-line titles, and the bottom row:
/// the account (which opens Settings), search and a new thread.
///
/// It has no surface of its own: it sits on the main panel, blurred behind
/// it, and arrives through that blur once it has begun: the list appears
/// and slides in from past the left edge with the finger (`ListArrival`),
/// and the bottom row comes into focus where it sits (`BottomRowArrival`).
/// Everything sits on one column (`Layout.edge`); the list blurs out under
/// the status bar and the bottom row (the scroll edge effect).
struct SidebarView: View {
    let state: SidebarState
    /// Where the list is. Never read by this body: only by the modifiers
    /// that show and move the list and its bottom row (`ListArrival`,
    /// `BottomRowArrival`) and end a search (`WhenGone`).
    let motion: PanelMotion
    let select: (String) -> Void
    let newThread: () -> Void
    let archive: (String) -> Void
    let delete: (String) -> Void
    let openSettings: () -> Void
    let openGitHub: () -> Void

    private static let barHeight = Layout.largeControl

    @State private var query = ""
    @State private var pendingDelete: ThreadRowState?
    @FocusState private var searchFocused: Bool

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.xxl) {
                if !searching { connectors }
                groups
            }
            .padding(.horizontal, Layout.rowInset)
            .padding(.vertical, Spacing.l)
            .modifier(ListArrival(motion: motion))
        }
        .scrollIndicators(.hidden)
        .scrollDismissesKeyboard(.immediately)
        .safeAreaBar(edge: .bottom, spacing: 0) {
            // Built once and only revealed, so its glass is not made in
            // the middle of the motion.
            bottomRow
                .modifier(BottomRowArrival(motion: motion))
                .frame(height: Self.barHeight)
                .floatingBarInset(onKeyboard: searchFocused)
        }
        .animation(Motion.pop(), value: searching)
        .modifier(WhenGone(motion: motion, action: endSearch))
        .alert(
            "Delete this thread?",
            isPresented: Binding(get: { pendingDelete != nil }, set: { if !$0 { pendingDelete = nil } }),
            presenting: pendingDelete
        ) { row in
            Button("Delete", role: .destructive) { delete(row.id) }
            Button("Cancel", role: .cancel) {}
        } message: { row in
            Text("“\(row.title)” and its machine will be deleted. This cannot be undone.")
        }
    }

    // MARK: Connectors

    /// The services the agent works with, each opening its own page.
    private var connectors: some View {
        Button(action: openGitHub) {
            HStack(spacing: Spacing.m) {
                Glyph("arrow.triangle.branch", size: .large, color: Palette.text)
                    .frame(width: Self.markSize)
                Text("GitHub")
                    .type(.sheetTitle, weight: .regular)
                    .foregroundStyle(Palette.text)
            }
            .padding(.horizontal, Layout.rowPadding)
            .frame(maxWidth: .infinity, minHeight: Layout.largeControl, alignment: .leading)
        }
        .buttonStyle(.row())
    }

    // MARK: Bottom row: the account, search, and a new thread

    /// A search is open while its field has the keyboard or holds words.
    private var searching: Bool { searchFocused || !query.isEmpty }

    private var bottomRow: some View {
        HStack(spacing: Spacing.s) {
            if !searching {
                accountButton.transition(.opacity.combined(with: .scale(scale: 0.8)))
            }
            searchField
            if searching {
                IconButton("xmark", label: "Close search", diameter: Self.barHeight, action: endSearch)
                    .transition(.opacity.combined(with: .scale(scale: 0.8)))
            } else {
                IconButton("square.and.pencil", label: "New thread", surface: .primary,
                           diameter: Self.barHeight) {
                    endSearch()
                    newThread()
                }
                .transition(.opacity.combined(with: .scale(scale: 0.8)))
            }
        }
    }

    private var searchField: some View {
        HStack(spacing: Spacing.s) {
            Glyph("magnifyingglass", size: .small, color: Palette.textTertiary)
            TextField("", text: $query, prompt: Text("Search").foregroundStyle(Palette.textTertiary))
                .type(.headline)
                .foregroundStyle(Palette.text)
                .focused($searchFocused)
                .submitLabel(.search)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
        }
        .padding(.horizontal, Spacing.l)
        .frame(maxWidth: .infinity, minHeight: Self.barHeight, maxHeight: Self.barHeight)
        .contentShape(.capsule)
        .onTapGesture { searchFocused = true }
        // The same glass as the buttons beside it: one material per row.
        .navGlass(in: .capsule, interactive: true)
    }

    private func endSearch() {
        searchFocused = false
        query = ""
    }

    /// The account's initial on glass. Tapping it opens Settings, where the
    /// email, the month's spend and the rest live. A red dot says something
    /// there needs a look: the app is offline, or the budget is spent.
    private var accountButton: some View {
        let alert = state.connection == .offline || (state.budgetFraction ?? 0) >= 1
        return IconButton(label: "Account and settings", diameter: Self.barHeight, action: openSettings) {
            Text(String(state.accountName.prefix(1)).uppercased())
                .type(.headline, weight: .semibold)
                .foregroundStyle(Palette.text)
        }
        .overlay(alignment: .topTrailing) {
            if alert {
                StatusDot(color: Tone.failed.color)
                    .padding(Spacing.xxs)
                    .background(Palette.backdrop, in: .circle)
                    .offset(x: Spacing.xxs, y: -Spacing.xxs)
                    .allowsHitTesting(false)
                    .transition(.scale.combined(with: .opacity))
            }
        }
        .animation(Motion.tone, value: alert)
        .accessibilityValue(state.connection == .offline ? "Offline" : (alert ? "Budget reached" : ""))
    }

    // MARK: Groups

    private var filtered: [ThreadRowState] {
        let q = query.trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty else { return state.rows }
        return state.rows.filter { $0.title.localizedCaseInsensitiveContains(q) }
    }

    @ViewBuilder
    private var groups: some View {
        let rows = filtered
        if rows.isEmpty {
            Text(state.rows.isEmpty ? "No threads yet" : "No threads match “\(query)”")
                .type(.subtitle)
                .foregroundStyle(Palette.textTertiary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, Layout.rowPadding)
        } else {
            let grouped = ThreadGroup.allCases.map { g in (g, rows.filter { $0.group == g }) }
            VStack(alignment: .leading, spacing: Spacing.xxl) {
                ForEach(grouped, id: \.0) { group, groupRows in
                    if !groupRows.isEmpty {
                        VStack(alignment: .leading, spacing: Spacing.xxs) {
                            header(group)
                            ForEach(groupRows) { row in
                                rowView(row)
                            }
                        }
                    }
                }
            }
        }
    }

    private func header(_ group: ThreadGroup) -> some View {
        Text(group.label)
            .type(.headline, weight: .medium)
            .foregroundStyle(Palette.text)
            .padding(.horizontal, Layout.rowPadding)
            .padding(.bottom, Spacing.s)
            .accessibilityAddTraits(.isHeader)
    }

    private func rowView(_ row: ThreadRowState) -> some View {
        Button {
            select(row.id)
        } label: {
            // A thread at work leads with its status mark; one asleep is
            // its title alone.
            HStack(spacing: Spacing.m) {
                if row.group != .earlier {
                    StatusMark(state: row.mark, size: Self.markSize)
                        .frame(width: Self.markSize, height: Self.markSize)
                }
                Text(row.title)
                    .type(.headline)
                    .foregroundStyle(Palette.text)
                    .lineLimit(1)
                Spacer(minLength: Spacing.s)
                if row.unread { StatusDot(color: Palette.text) }
            }
            .padding(.horizontal, Layout.rowPadding)
            .padding(.vertical, Spacing.m)
            .frame(maxWidth: .infinity, minHeight: Layout.tapTarget, alignment: .leading)
        }
        .buttonStyle(.row())
        .contextMenu {
            Button("Archive", systemImage: "archivebox") { archive(row.id) }
            Button("Delete…", systemImage: "trash", role: .destructive) { pendingDelete = row }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(row.accessibilityText)
        .accessibilityAddTraits(row.id == state.selectedID ? .isSelected : [])
    }

    private static let markSize: CGFloat = 20
}

/// The list arriving. At `PanelMotion.listStart` it appears, in its own
/// time and not the finger's (`Motion.listAppear`): sharp, fully lit, and
/// `drift` short of its place, cut off at the screen's left edge. It slides
/// the rest of the way with the finger, slower than it. Closing, it goes
/// at the same point, still sliding: it moves at one rate the whole way,
/// seen or not, so it never stands still while it fades.
private struct ListArrival: ViewModifier {
    let motion: PanelMotion

    private static let drift: CGFloat = 56

    @State private var shown = false

    func body(content: Content) -> some View {
        let left = (1 - motion.sidebar) / (1 - PanelMotion.listStart)
        content
            .opacity(shown ? 1 : 0)
            .offset(x: -left * Self.drift)
            // The panels move without animation, a value a frame: a change
            // that plays in its own time is made here, on its own.
            .onChange(of: motion.listShown, initial: true) { _, listShown in
                withAnimation(Motion.listAppear) { shown = listShown }
            }
    }
}

/// The bottom row arriving with the list, where it sits, out of a blur. It
/// leaves ahead of the list: the moment the list is pulled or sent away
/// (`PanelMotion.bottomRowShown`), and it is back if the list stays.
private struct BottomRowArrival: ViewModifier {
    let motion: PanelMotion

    private static let haze: CGFloat = 10

    @State private var shown = false

    func body(content: Content) -> some View {
        content
            .opacity(shown ? 1 : 0)
            .blur(radius: shown ? 0 : Self.haze)
            .onChange(of: motion.bottomRowShown, initial: true) { _, rowShown in
                withAnimation(Motion.listAppear) { shown = rowShown }
            }
    }
}

/// Runs `action` when the list goes: a search ends there.
private struct WhenGone: ViewModifier {
    let motion: PanelMotion
    let action: () -> Void

    func body(content: Content) -> some View {
        content.onChange(of: motion.listShown) { _, listShown in
            if !listShown { action() }
        }
    }
}

private extension ThreadGroup {
    var label: String {
        switch self {
        case .needsYou: "Needs you"
        case .running: "Running"
        case .earlier: "Earlier"
        }
    }
}
