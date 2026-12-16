import SwiftUI

/// A thread this thread's agent started, at the moment it did: its mark,
/// its title and how it is doing now, as the thread list tells it, because
/// that is what it is, a thread of its own that carries on whether or not
/// this one does. A tap goes to it.
struct StartedThreadCard: View {
    let state: StartedThreadState
    let open: (_ threadID: String) -> Void

    var body: some View {
        if let row = state.row {
            Button { open(state.threadID) } label: {
                HStack(spacing: Spacing.s) {
                    ThreadRowLabel(row: row, kind: "New thread")
                    Image(systemName: "chevron.right")
                        .icon(.micro)
                        .foregroundStyle(Palette.textFaint)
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
            MomentRow(text: "Started the thread “\(state.title)”, \(state.archived ? "archived" : "deleted") since") {
                Image(systemName: "arrow.turn.down.right")
                    .icon(.small, weight: .medium)
                    .foregroundStyle(Palette.textTertiary)
            }
        }
    }
}

/// Where a thread came from: the chip under the header of a thread another
/// thread's agent started. It shows the parent's state as it is now, and a
/// tap goes back to it.
struct OriginChip: View {
    let origin: ThreadOriginState
    let open: (_ threadID: String) -> Void

    var body: some View {
        Button { open(origin.threadID) } label: {
            HStack(spacing: Spacing.s - Spacing.xxs) {
                Image(systemName: "arrow.turn.left.up")
                    .icon(.micro)
                    .foregroundStyle(Palette.textTertiary)
                    .accessibilityHidden(true)
                StatusMark(state: origin.mark, size: 12)
                    .frame(width: 12, height: 12)
                    .markOwner(origin.threadID)
                Text(origin.title)
                    .type(.caption, weight: .medium)
                    .foregroundStyle(Palette.textStrong)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .padding(.horizontal, Spacing.m)
            .frame(height: 30)
            .navGlass(in: .capsule, interactive: true)
            .frame(minHeight: Layout.tapTarget)
            .contentShape(.rect)
        }
        .buttonStyle(.press())
        .accessibilityLabel("Started by \(origin.title)")
        .accessibilityHint("Opens that thread")
    }
}
