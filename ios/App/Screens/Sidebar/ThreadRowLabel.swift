import SwiftUI

/// A thread as a row: its status mark, its title and one line of what is
/// happening. The card a parent thread shows for a thread its agent
/// started is made of these.
struct ThreadRowLabel: View {
    let row: ThreadRowState
    /// Inside its parent: what it is there ("New thread"), said before what
    /// is happening. Which thread started it is plain, and whether it has
    /// been read is the thread list's to say.
    var kind: String?

    private var origin: String? { kind == nil ? row.origin : nil }
    private var unread: Bool { kind == nil && row.unread }

    var body: some View {
        HStack(alignment: .top, spacing: Spacing.m) {
            StatusMark(state: row.mark, size: Self.markSize)
                .frame(width: Self.markSize, height: Self.markSize)
                .markOwner(row.id)
                .padding(.top, origin == nil ? 1 : 1 + Self.originHeight)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                if let origin {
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
                    .type(.rowTitle, weight: unread ? .semibold : .medium)
                    .foregroundStyle(Palette.text)
                    .multilineTextAlignment(.leading)
                    .lineLimit(2)
                Text([kind, row.subtitle].compactMap { $0 }.joined(separator: " · "))
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
            if unread {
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
