import SwiftUI

/// A thread its parent's agent started, on the card the parent shows for
/// it: its title and one line of what is happening. The words say it alone.
struct ThreadRowLabel: View {
    let row: ThreadRowState
    /// What it is there ("New thread"), said before what is happening.
    let kind: String

    var body: some View {
        HStack(alignment: .top, spacing: Spacing.m) {
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(row.title)
                    .type(.rowTitle)
                    .foregroundStyle(Palette.text)
                    .multilineTextAlignment(.leading)
                    .lineLimit(2)
                Text(kind + " · " + row.subtitle)
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
        }
    }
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
