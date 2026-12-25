import SwiftUI

/// A thread this thread's agent started, at the moment it did: its title
/// and how it is doing now, as the thread list tells it, because
/// that is what it is, a thread of its own that carries on whether or not
/// this one does. A tap goes to it.
struct StartedThreadCard: View {
    let state: StartedThreadState
    let open: (_ threadID: String) -> Void

    var body: some View {
        if let row = state.row {
            Button {
                open(state.threadID)
            } label: {
                HStack(spacing: Spacing.s) {
                    words(of: row)
                    TrailingChevron()
                }
                .card(padding: Layout.cardPadding)
            }
            .buttonStyle(.press(.row))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Started a thread: \(row.title), \(row.subtitle)")
            .accessibilityHint("Opens that thread")
            .accessibilityAddTraits(.isButton)
        } else {
            // Gone from the list since: the moment stays, and leads nowhere.
            MomentRow(text: "Started the thread “\(state.title)”, \(state.archived ? "archived" : "deleted") since")
        }
    }

    /// Its title, and one line of what is happening.
    private func words(of row: ThreadRowState) -> some View {
        HStack(alignment: .top, spacing: Spacing.m) {
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(row.title)
                    .type(.rowTitle)
                    .foregroundStyle(Palette.text)
                    .multilineTextAlignment(.leading)
                    .lineLimit(2)
                Text("New thread · " + row.subtitle)
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
        }
    }
}

/// Where a thread came from: the chip under the header of a thread another
/// thread's agent started. A tap goes back to it.
struct OriginChip: View {
    let origin: ThreadOriginState
    let open: (_ threadID: String) -> Void

    /// Lower than a chip: it says where this came from, and little more.
    private static let height: CGFloat = 30

    var body: some View {
        Button {
            open(origin.threadID)
        } label: {
            HStack(spacing: Spacing.snug) {
                Image(systemName: "arrow.turn.left.up")
                    .icon(.micro)
                    .foregroundStyle(Palette.textTertiary)
                    .accessibilityHidden(true)
                Text(origin.title)
                    .type(.caption, weight: .medium)
                    .foregroundStyle(Palette.textStrong)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .padding(.horizontal, Spacing.m)
            .glassCapsule(height: Self.height, interactive: true)
            .frame(minHeight: Layout.tapTarget)
            .contentShape(.rect)
        }
        .buttonStyle(.press())
        .accessibilityLabel("Started by \(origin.title)")
        .accessibilityHint("Opens that thread")
    }
}
