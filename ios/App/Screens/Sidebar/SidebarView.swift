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
                .padding(.horizontal, 18)
                .padding(.top, 10)

            ScrollView {
                groups
                    .padding(.horizontal, 10)
                    .padding(.top, 24)
                    .padding(.bottom, 16)
            }
            .scrollIndicators(.hidden)
            .scrollDismissesKeyboard(.immediately)

            footer
        }
        .background(Palette.background.ignoresSafeArea())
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
        HStack(spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 15, weight: .medium))
                    .foregroundStyle(Palette.text(0.4))
                    .accessibilityHidden(true)
                TextField("", text: $query, prompt: Text("Search threads").foregroundStyle(Palette.text(0.4)))
                    .type(.body)
                    .foregroundStyle(Palette.text)
                    .focused($searchFocused)
                    .submitLabel(.search)
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
                if !query.isEmpty {
                    Button {
                        query = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(Palette.text(0.35))
                            .frame(width: 32, height: 42)
                    }
                    .buttonStyle(.press(0.85))
                    .accessibilityLabel("Clear search")
                }
            }
            .padding(.leading, 14)
            .padding(.trailing, query.isEmpty ? 14 : 4)
            .frame(height: 42)
            .background(Palette.field, in: .capsule)

            Button(action: newThread) {
                Image(systemName: "plus")
                    .font(.system(size: 20, weight: .regular))
                    .foregroundStyle(Palette.onPrimary)
                    .frame(width: 42, height: 42)
                    .background(Palette.text, in: .circle)
                    .frame(width: 44, height: 44)
            }
            .buttonStyle(NewThreadButtonStyle())
            .accessibilityLabel("New thread")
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
                .foregroundStyle(Palette.text(0.4))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 12)
        } else {
            let grouped = ThreadGroup.allCases.map { g in (g, rows.filter { $0.group == g }) }
            let indexed = Self.indices(for: grouped.map(\.1))
            VStack(alignment: .leading, spacing: 20) {
                ForEach(grouped, id: \.0) { group, groupRows in
                    if !groupRows.isEmpty {
                        VStack(alignment: .leading, spacing: 2) {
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
        .foregroundStyle(group == .needsYou ? Palette.amber : Palette.text(0.4))
        .padding(.horizontal, 12)
        .padding(.bottom, 8)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }

    private func rowView(_ row: ThreadRowState, index: Int) -> some View {
        let selected = row.id == state.selectedID
        let dim = row.group == .earlier && !row.unread && !selected
        return Button {
            select(row.id)
        } label: {
            HStack(alignment: .top, spacing: 10) {
                StatusDot(color: row.dotColor, size: 8, pulsing: row.pulsing)
                    .padding(.top, 6)
                VStack(alignment: .leading, spacing: 3) {
                    Text(row.title)
                        .type(.rowTitle, weight: row.unread ? .semibold : .medium)
                        .foregroundStyle(Palette.text(dim ? 0.75 : 1))
                        .lineLimit(2)
                    Text(row.subtitle)
                        .type(.subtitle)
                        .foregroundStyle(row.tone == .failed ? Palette.red.opacity(0.85) : Palette.text(0.5))
                        .lineLimit(1)
                }
                Spacer(minLength: 0)
                if row.unread {
                    Circle()
                        .fill(Palette.text)
                        .frame(width: 7, height: 7)
                        .padding(.top, 7)
                        .accessibilityHidden(true)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .frame(minHeight: 44)
        }
        .buttonStyle(RowButtonStyle(selected: selected))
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
            HStack(spacing: 12) {
                Text(String(state.accountName.prefix(1)).uppercased())
                    .type(.callout, weight: .semibold)
                    .foregroundStyle(Palette.text)
                    .frame(width: 36, height: 36)
                    .background(Palette.avatar, in: .circle)
                VStack(alignment: .leading, spacing: 6) {
                    Text(state.accountName)
                        .type(.rowTitle)
                        .foregroundStyle(Palette.text)
                        .lineLimit(1)
                    if let fraction = state.budgetFraction {
                        GeometryReader { geo in
                            ZStack(alignment: .leading) {
                                Capsule().fill(Color.white.opacity(0.1))
                                Capsule()
                                    .fill(fraction >= 1 ? Palette.red : Palette.text(0.6))
                                    .frame(width: geo.size.width * min(1, max(0, fraction)))
                            }
                        }
                        .frame(height: 3)
                        .accessibilityHidden(true)
                    }
                    HStack(spacing: 6) {
                        Text(state.spendText)
                        if state.connection != .live {
                            Text("·")
                            Text(state.connection == .offline ? "Offline" : "Connecting…")
                                .foregroundStyle(state.connection == .offline ? Palette.red : Palette.text(0.45))
                        }
                    }
                    .type(.caption)
                    .foregroundStyle(Palette.text(0.45))
                    .lineLimit(1)
                }
                Spacer(minLength: 0)
                Image(systemName: "gearshape")
                    .font(.system(size: 16, weight: .regular))
                    .foregroundStyle(Palette.text(0.35))
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, 20)
            .padding(.top, 14)
            .padding(.bottom, 8)
            .contentShape(.rect)
        }
        .buttonStyle(.press(0.97))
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
        case .idle: Palette.text(0.18)
        default: tone.color
        }
    }

    var accessibilityText: String {
        var parts = [title, subtitle]
        if unread { parts.append("unread") }
        return parts.joined(separator: ", ")
    }
}

/// A row highlights while pressed and compresses a little.
private struct RowButtonStyle: ButtonStyle {
    let selected: Bool

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                configuration.isPressed ? Color.white.opacity(0.06) : (selected ? Palette.field : .clear),
                in: .rect(cornerRadius: 16, style: .continuous)
            )
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
            .animation(configuration.isPressed ? Motion.pressDown : Motion.pressRelease, value: configuration.isPressed)
    }
}

/// The new-thread button turns a quarter as it compresses.
private struct NewThreadButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.85 : 1)
            .rotationEffect(.degrees(configuration.isPressed ? 90 : 0))
            .animation(configuration.isPressed ? Motion.pressDown : .spring(duration: 0.3, bounce: 0.5),
                       value: configuration.isPressed)
    }
}
