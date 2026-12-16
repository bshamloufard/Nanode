import SwiftUI

// What a command is and what it printed, drawn the same way wherever it is
// read: a background task's page and a step's.

/// A command as it was typed. A long one shows its first lines, and all of
/// it on a tap.
struct CommandBlock: View {
    let command: String
    var lines = 2
    /// The page it is on stops following its end: the reader is up here.
    var opens: () -> Void = {}
    @State private var open = false

    var body: some View {
        Button {
            opens()
            withAnimation(Motion.disclose) { open.toggle() }
        } label: {
            Text(DisplayText.text(command))
                .type(.monoSmall)
                .lineSpacing(2)
                .foregroundStyle(Palette.textStrong)
                .folded(to: lines, isOpen: open)
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, Spacing.m)
                .padding(.vertical, Spacing.s + Spacing.xxs)
                .background(Palette.card, in: .rounded(Radius.inset))
        }
        .buttonStyle(.press(.row))
        .accessibilityLabel("Command: \(command)")
        .accessibilityHint(open ? "Shows less of the command" : "Shows the whole command")
    }
}

/// One line of a log: its runs in the terminal's colours, wrapped to the
/// page's width.
struct LogLineView: View, Equatable {
    let line: LogLine

    var body: some View {
        Text(Self.attributed(line))
            .type(.monoSmall)
            .lineSpacing(2)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.vertical, 1)
    }

    private static func attributed(_ line: LogLine) -> AttributedString {
        var out = AttributedString()
        for run in line.runs {
            var piece = AttributedString(run.text)
            piece.foregroundColor = color(run)
            if run.bold { piece.inlinePresentationIntent = .stronglyEmphasized }
            out.append(piece)
        }
        // An empty line still takes a line's height.
        if out.characters.isEmpty { out = AttributedString(" ") }
        return out
    }

    /// The terminal's sixteen colours. Backgrounds are not drawn, so black
    /// (0) would vanish into the page: it reads as the default instead.
    private static func color(_ run: LogRun) -> Color {
        if let index = run.color, index > 0, TerminalPalette.ansi.indices.contains(index) {
            return TerminalPalette.ansi[index]
        }
        return run.dim ? Palette.textTertiary : Palette.textStrong
    }
}
