import SwiftUI

/// A thread this thread's agent started, at the moment it did. The thread
/// is shown as the thread list shows it, live, because that is what it
/// is: a thread of its own, with its own machine, that carries on whether
/// or not this one does. A tap goes to it.
struct StartedThreadCard: View {
    let state: StartedThreadState
    let open: (_ threadID: String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            CardHeader("Started a thread") {
                if state.row != nil { Text("Runs by itself") }
            }
            if let row = state.row {
                Button { open(state.threadID) } label: {
                    HStack(alignment: .center, spacing: Spacing.s) {
                        ThreadRowLabel(row: row, showsOrigin: false, showsUnread: false)
                        Image(systemName: "chevron.right")
                            .icon(.micro)
                            .foregroundStyle(Palette.textFaint)
                            .accessibilityHidden(true)
                    }
                    .padding(.horizontal, Layout.rowPadding)
                    .padding(.vertical, Spacing.m)
                    .frame(maxWidth: .infinity, minHeight: Layout.tapTarget, alignment: .leading)
                }
                .buttonStyle(.row())
                .animation(Motion.tone, value: row.tone)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Started a thread: \(row.title), \(row.subtitle)")
                .accessibilityHint("Opens that thread")
                .accessibilityAddTraits(.isButton)
            } else {
                // Gone from the list since: the moment stays, and leads
                // nowhere.
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    Text(state.title)
                        .type(.rowTitle)
                        .foregroundStyle(Palette.textSecondary)
                        .lineLimit(2)
                    Text(state.archived ? "Archived" : "Deleted")
                        .type(.subtitle)
                        .foregroundStyle(Palette.textTertiary)
                }
                .padding(.horizontal, Layout.rowPadding)
                .padding(.vertical, Spacing.m)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .combine)
            }
        }
        .card(padding: CardHeader<EmptyView>.rowsInset)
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
                StatusDot(color: origin.tone.color, size: StatusDot.small, pulsing: origin.pulsing)
                    .animation(Motion.tone, value: origin.tone)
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
