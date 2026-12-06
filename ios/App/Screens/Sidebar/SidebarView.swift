import SwiftUI

/// The thread list: search, new thread, three groups (Needs you, Running,
/// Earlier) and the account footer, which opens Settings.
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
    @State private var pendingDelete: ThreadRowState?
    @FocusState private var searchFocused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 0) {
            searchBar
                .padding(.horizontal, Layout.edge)
                .padding(.top, Spacing.xs)

            ScrollView {
                groups
                    .padding(.horizontal, Layout.rowInset)
                    .padding(.top, Spacing.xl)
                    .padding(.bottom, Spacing.l)
            }
            .scrollIndicators(.hidden)
            .scrollDismissesKeyboard(.immediately)

            footer
        }
        .onChange(of: progress < 0.01) { _, closed in
            if closed { searchFocused = false }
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

    // MARK: Search and new thread

    private var searchBar: some View {
        HStack(spacing: Spacing.s) {
            HStack(spacing: Spacing.s) {
                Glyph("magnifyingglass", size: .small, color: Palette.textTertiary)
                TextField("", text: $query, prompt: Text("Search threads").foregroundStyle(Palette.textTertiary))
                    .type(.body)
                    .foregroundStyle(Palette.text)
                    .focused($searchFocused)
                    .submitLabel(.search)
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
                if !query.isEmpty {
                    IconButton("xmark.circle.fill", label: "Clear search", surface: .plain) { query = "" }
                }
            }
            .padding(.leading, Spacing.l)
            .padding(.trailing, query.isEmpty ? Spacing.l : 0)
            .frame(height: Layout.tapTarget)
            .background(Palette.field, in: .capsule)

            // The same glass control as the header's, in the same place a
            // panel over: every way between places looks alike.
            IconButton("plus", label: "New thread", action: newThread)
        }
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

    // MARK: Footer

    private var footer: some View {
        Button(action: openSettings) {
            HStack(spacing: Spacing.m) {
                Text(String(state.accountName.prefix(1)).uppercased())
                    .type(.callout, weight: .semibold)
                    .foregroundStyle(Palette.text)
                    .frame(width: 36, height: 36)
                    .background(Palette.raised, in: .circle)
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    Text(state.accountName)
                        .type(.rowTitle)
                        .foregroundStyle(Palette.text)
                        .lineLimit(1)
                    if let fraction = state.budgetFraction {
                        Meter(fraction: fraction, color: fraction >= 1 ? Palette.red : Palette.textSecondary)
                    }
                    HStack(spacing: Spacing.xs) {
                        Text(state.spendText)
                        if state.connection != .live {
                            Text("·")
                            Text(state.connection == .offline ? "Offline" : "Connecting…")
                                .foregroundStyle(state.connection == .offline ? Palette.red : Palette.textTertiary)
                        }
                    }
                    .type(.caption)
                    .foregroundStyle(Palette.textTertiary)
                    .lineLimit(1)
                }
                Spacer(minLength: 0)
                Glyph("gearshape", color: Palette.textTertiary)
            }
            .padding(.horizontal, Layout.rowPadding)
            .padding(.vertical, Spacing.m)
        }
        .buttonStyle(.row())
        .padding(.horizontal, Layout.rowInset)
        .padding(.bottom, Spacing.xs)
        .accessibilityLabel("Settings, \(state.accountName), \(state.spendText)")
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
