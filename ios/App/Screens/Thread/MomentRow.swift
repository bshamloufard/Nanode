import SwiftUI

/// One line about something that happened beside the work: a task that
/// ended, a decision that was made, a note. A mark in the column the live
/// row's mark stands in, a few words, and a chevron where it leads on,
/// turned down while what it unfolds is open.
struct MomentRow<Mark: View>: View {
    let text: String
    /// It is worth reading, not only passing: a step brighter.
    var isLoud = false
    var lines = 3
    var isOpen = false
    /// Nil where there is nothing more to see.
    var action: (() -> Void)?
    @ViewBuilder var mark: Mark

    var body: some View {
        if let action {
            Button(action: action) { row }
                .buttonStyle(.press(.row))
        } else {
            row
        }
    }

    private var row: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
            mark
                .frame(width: RailLine.column)
                .accessibilityHidden(true)
            words
                .type(.callout, weight: .regular)
                .lineSpacing(2)
                .textRenderer(TurningChevron(isOpen: isOpen))
                .lineLimit(lines)
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, TimelineLayout.hold)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    private var words: Text {
        let words = Text(text).foregroundStyle(isLoud ? Palette.textStrong : Palette.textSecondary)
        return action == nil ? words : words.withChevron
    }
}
