import SwiftUI

/// One line about something that happened beside the work: a task that
/// ended, a decision that was made, a note. A few words, and a chevron where
/// it leads on, turned down while what it unfolds is open.
struct MomentRow: View {
    let text: String
    /// It ended badly, or warns: then the words are in that colour, as
    /// nothing else says so.
    var tone: Tone?
    var lines = 3
    var isOpen = false
    /// Nil where there is nothing more to see.
    var action: (() -> Void)?

    var body: some View {
        if let action {
            Button(action: action) { row }
                .buttonStyle(.press(.row))
        } else {
            row
        }
    }

    private var row: some View {
        words
            .type(.callout, weight: .regular)
            .lineSpacing(2)
            .textRenderer(TurningChevron(isOpen: isOpen))
            .lineLimit(lines)
            .multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.vertical, TimelineLayout.hold)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var words: Text {
        let words = Text(text).foregroundStyle(tone?.color ?? Palette.textSecondary)
        return action == nil ? words : words.withChevron
    }
}
