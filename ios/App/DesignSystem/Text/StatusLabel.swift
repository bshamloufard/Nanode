import SwiftUI

/// A state dot: the smallest mark, and where much of the app's colour
/// lives.
struct StatusDot: View {
    var color: Color
    private static let size: CGFloat = 8

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: Self.size, height: Self.size)
            .accessibilityHidden(true)
    }
}

/// A state, said: a mark in the tone's colour, then a few words in grey
/// ("Needs your decision", "Approved", "Done"). The line over a sheet's or
/// a card's title, and a turn's last word.
///
/// The colour is the mark's alone. The words never take it: a sentence in
/// a hue is harder to read and says nothing the mark has not said.
struct StatusLabel: View {
    let text: String
    let tone: Tone
    /// What an agent is doing; without it there is a dot.
    var mark: StatusMarkState?
    /// A quieter second half ("1m 58s · $0.34").
    var detail: String?
    /// The second half counts up from here instead ("0:42").
    var since: Date?

    init(_ text: String, tone: Tone, mark: StatusMarkState? = nil, detail: String? = nil, since: Date? = nil) {
        self.text = text
        self.tone = tone
        self.mark = mark
        self.detail = detail
        self.since = since
    }

    var body: some View {
        HStack(spacing: Spacing.s) {
            if let mark { StatusMark(state: mark) } else { StatusDot(color: tone.color) }
            Text(text)
                .type(.label, weight: .semibold)
                // Nothing happening is said more quietly.
                .foregroundStyle(tone == .idle ? Palette.textSecondary : Palette.text)
            if let since {
                EverySecond(from: since) { now in
                    second(Formats.clock(now.timeIntervalSince(since)))
                        .monospacedDigit()
                }
            } else if let detail {
                second(detail)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private func second(_ text: String) -> some View {
        Text(text)
            .type(.label, weight: .regular)
            .foregroundStyle(Palette.textTertiary)
    }
}

extension View {
    /// Marks a line as a warning (`.user`) or an error (`.failed`): the
    /// tone's glyph goes before it, in the tone's colour, and the words
    /// keep their own grey. Nil marks nothing.
    func flagged(_ tone: Tone?) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.snug) {
            if let tone {
                Image(systemName: tone.flagSymbol)
                    .imageScale(.small)
                    .foregroundStyle(tone.color)
                    .accessibilityLabel(tone == .failed ? "Error" : "Warning")
            }
            self
        }
    }
}

private extension Tone {
    var flagSymbol: String {
        switch self {
        case .failed: "exclamationmark.circle.fill"
        case .done: "checkmark.circle.fill"
        case .agent, .user, .idle: "exclamationmark.triangle.fill"
        }
    }
}
