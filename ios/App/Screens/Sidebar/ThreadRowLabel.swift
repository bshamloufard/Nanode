import SwiftUI

/// A thread as a row: its status mark, its title and one line of what is
/// happening. The thread list is made of these, and so is the card a
/// parent thread shows for a thread its agent started: a thread looks the
/// same wherever it is met.
struct ThreadRowLabel: View {
    let row: ThreadRowState
    /// An old, read thread in the list steps back a level.
    var dim = false
    /// The line over the title that says which thread started this one.
    /// Off where that is already plain (inside the parent).
    var showsOrigin = true
    var showsUnread = true

    var body: some View {
        HStack(alignment: .top, spacing: Spacing.m) {
            StatusMark(state: row.mark, size: Self.markSize)
                .frame(width: Self.markSize, height: Self.markSize)
                .markOwner(row.id)
                .padding(.top, showsOrigin && row.origin != nil ? 1 + Self.originHeight : 1)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                if showsOrigin, let origin = row.origin {
                    HStack(spacing: Spacing.xs) {
                        Image(systemName: "arrow.turn.down.right")
                            .icon(.micro)
                            .accessibilityHidden(true)
                        Text(origin).lineLimit(1)
                    }
                    .type(.caption)
                    .foregroundStyle(Palette.textTertiary)
                    .frame(height: Self.originHeight - Spacing.xxs, alignment: .top)
                }
                Text(row.title)
                    .type(.rowTitle, weight: row.unread && showsUnread ? .semibold : .medium)
                    .foregroundStyle(dim ? Palette.textStrong : Palette.text)
                    .multilineTextAlignment(.leading)
                    .lineLimit(2)
                Text(row.subtitle)
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
            if row.unread && showsUnread {
                StatusDot(color: Palette.text)
                    .padding(.top, 6)
            }
        }
    }

    /// The origin line's height with its gap, so the mark stays beside the title.
    private static let originHeight: CGFloat = 18
    private static let markSize: CGFloat = 20
}

extension ThreadRowState {
    /// The row, read out: where it came from, its title, what is happening.
    var accessibilityText: String {
        var parts: [String] = []
        if let origin { parts.append("Started by \(origin)") }
        parts += [title, subtitle]
        if unread { parts.append("unread") }
        return parts.joined(separator: ", ")
    }
}
