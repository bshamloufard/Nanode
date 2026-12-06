import SwiftUI

/// The thread list: a title and search at the top, three groups (Needs
/// you, Running, Earlier), and the bottom row: the account (which opens
/// Settings) and a new thread.
///
/// Everything sits on one column (`Layout.edge`); the top row is level with
/// the main panel's header, and both rows are glass over the list, which
/// fades out under them.
struct SidebarView: View {
    let state: SidebarState
    /// 0 closed … 1 open; rows fade and slide in with it.
    let progress: CGFloat
    let isDragging: Bool
    let select: (String) -> Void
    let newThread: () -> Void
    let archive: (String) -> Void
    let delete: (String) -> Void
    let openSettings: () -> Void

    @State private var query = ""
    @State private var searching = false
    @State private var pendingDelete: ThreadRowState?
    @FocusState private var searchFocused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ScrollView {
            groups
                .padding(.horizontal, Layout.rowInset)
                .padding(.top, Spacing.l)
                .padding(.bottom, Spacing.l)
        }
        .scrollIndicators(.hidden)
        .scrollDismissesKeyboard(.immediately)
        .safeAreaInset(edge: .top, spacing: 0) {
            topRow
                .padding(.horizontal, Layout.edge)
                .padding(.top, Layout.edgeVertical)
                .background(alignment: .top) {
                    EdgeFade(edge: .top, height: 96, color: Palette.backdrop, solid: 0.55)
                        .ignoresSafeArea(edges: .top)
                }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            // Typing a search, the keyboard has the bottom: the row would
            // only ride up over the results.
            if !searchFocused {
                bottomRow
                    .padding(.horizontal, Layout.edge)
                    .padding(.bottom, Layout.edgeVertical)
                    .background(alignment: .bottom) {
                        EdgeFade(edge: .bottom, height: 96, color: Palette.backdrop, solid: 0.35)
                            .ignoresSafeArea(edges: .bottom)
                    }
                    .transition(.opacity)
            }
        }
        .onChange(of: progress < 0.01) { _, closed in
            if closed { endSearch() }
        }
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

    // MARK: Top row: the title, or the search field

    private var topRow: some View {
        HStack(spacing: Spacing.s) {
            if searching {
                searchField
                    .transition(.opacity.combined(with: .scale(scale: 0.96, anchor: .trailing)))
                IconButton("xmark", label: "Close search", action: endSearch)
            } else {
                Text("Threads")
                    .type(.sheetTitle)
                    .foregroundStyle(Palette.text)
                    .accessibilityAddTraits(.isHeader)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .transition(.opacity)
                IconButton("magnifyingglass", label: "Search threads") {
                    withAnimation(Motion.pop()) { searching = true }
                    searchFocused = true
                }
            }
        }
        .frame(height: Layout.tapTarget)
    }

    private var searchField: some View {
        HStack(spacing: Spacing.s) {
            Glyph("magnifyingglass", size: .small, color: Palette.textTertiary)
            TextField("", text: $query, prompt: Text("Search threads").foregroundStyle(Palette.textTertiary))
                .type(.body)
                .foregroundStyle(Palette.text)
                .focused($searchFocused)
                .submitLabel(.search)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
        }
        .padding(.horizontal, Spacing.l)
        .frame(maxWidth: .infinity, minHeight: Layout.tapTarget, maxHeight: Layout.tapTarget)
        // The same glass as the buttons beside it: one material per row.
        .navGlass(in: .capsule)
    }

    private func endSearch() {
        searchFocused = false
        guard searching else { return }
        withAnimation(Motion.pop()) {
            searching = false
            query = ""
        }
    }

    // MARK: Bottom row: the account, and a new thread

    private var bottomRow: some View {
        HStack {
            accountButton
            Spacer(minLength: 0)
            IconButton("plus", label: "New thread", surface: .primary, diameter: Layout.largeControl) {
                endSearch()
                newThread()
            }
        }
    }

    /// The account's initial on glass. Tapping it opens Settings, where the
    /// email, the month's spend and the rest live. A red dot says something
    /// there needs a look: the app is offline, or the budget is spent.
    private var accountButton: some View {
        let alert = state.connection == .offline || (state.budgetFraction ?? 0) >= 1
        return IconButton(label: "Account and settings", diameter: Layout.largeControl, action: openSettings) {
            Text(String(state.accountName.prefix(1)).uppercased())
                .type(.headline, weight: .semibold)
                .foregroundStyle(Palette.text)
        }
        .overlay(alignment: .topTrailing) {
            if alert {
                StatusDot(color: Palette.red)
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
            let indexed = Self.indices(for: grouped.map(\.1))
            VStack(alignment: .leading, spacing: Spacing.xl) {
                ForEach(grouped, id: \.0) { group, groupRows in
                    if !groupRows.isEmpty {
                        VStack(alignment: .leading, spacing: Spacing.xxs) {
                            header(group, count: groupRows.count)
                            ForEach(groupRows) { row in
                                rowView(row, index: indexed[row.id] ?? 0)
                            }
                        }
                    }
                }
            }
        }
    }

    private static func indices(for groups: [[ThreadRowState]]) -> [String: Int] {
        var out: [String: Int] = [:]
        var i = 0
        for g in groups { for r in g { out[r.id] = i; i += 1 } }
        return out
    }

    private func header(_ group: ThreadGroup, count: Int) -> some View {
        HStack {
            Text(group.label)
            Spacer()
            if group != .earlier { Text("\(count)") }
        }
        .type(.label, weight: .semibold)
        .foregroundStyle(group == .needsYou ? Palette.amber : Palette.textTertiary)
        .padding(.horizontal, Layout.rowPadding)
        .padding(.bottom, Spacing.s)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }

    private func rowView(_ row: ThreadRowState, index: Int) -> some View {
        let selected = row.id == state.selectedID
        let dim = row.group == .earlier && !row.unread && !selected
        return Button {
            select(row.id)
        } label: {
            HStack(alignment: .top, spacing: Spacing.m) {
                StatusDot(color: row.dotColor, pulsing: row.pulsing)
                    .padding(.top, 6)
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    Text(row.title)
                        .type(.rowTitle, weight: row.unread ? .semibold : .medium)
                        .foregroundStyle(dim ? Palette.textStrong : Palette.text)
                        .lineLimit(2)
                    Text(row.subtitle)
                        .type(.subtitle)
                        .foregroundStyle(row.tone == .failed ? Palette.red : Palette.textSecondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 0)
                if row.unread {
                    StatusDot(color: Palette.text)
                        .padding(.top, 6)
                }
            }
            .padding(.horizontal, Layout.rowPadding)
            .padding(.vertical, Spacing.m)
            .frame(maxWidth: .infinity, minHeight: Layout.tapTarget, alignment: .leading)
        }
        .buttonStyle(.row(selected: selected))
        .opacity(0.2 + progress * 0.8)
        .offset(x: (1 - progress) * -24)
        .animation(
            isDragging || reduceMotion ? nil : Motion.navigation(duration: 0.55).delay(Double(index) * 0.035),
            value: progress
        )
        .contextMenu {
            Button("Archive", systemImage: "archivebox") { archive(row.id) }
            Button("Delete…", systemImage: "trash", role: .destructive) { pendingDelete = row }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(row.accessibilityText)
        .accessibilityAddTraits(selected ? .isSelected : [])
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

private extension ThreadRowState {
    var dotColor: Color {
        switch tone {
        case .idle: Palette.textFaint
        default: tone.color
        }
    }

    var accessibilityText: String {
        var parts = [title, subtitle]
        if unread { parts.append("unread") }
        return parts.joined(separator: ", ")
    }
}
