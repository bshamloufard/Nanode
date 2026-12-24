import SwiftUI

/// Copies a text, with the tap of something done. Its label is told how
/// often it has, so that it can say so.
struct CopyButton<Label: View>: View {
    let text: String
    @ViewBuilder let label: (_ copies: Int) -> Label
    @State private var copies = 0

    var body: some View {
        Button {
            UIPasteboard.general.string = text
            copies += 1
        } label: {
            label(copies)
        }
        .sensoryFeedback(.success, trigger: copies)
    }
}

/// The copy glyph, a check for a moment after each copy.
struct CopyGlyph: View {
    let copies: Int
    /// How long the check stays.
    private static let stays: Duration = .seconds(1.6)
    @State private var copied = false

    var body: some View {
        Image(systemName: copied ? "checkmark" : "square.on.square")
            .icon(.small, weight: .medium)
            .foregroundStyle(copied ? Palette.text : Palette.textTertiary)
            .contentTransition(.symbolEffect(.replace))
            .task(id: copies) {
                guard copies > 0 else { return }
                copied = true
                try? await Task.sleep(for: Self.stays)
                if !Task.isCancelled { copied = false }
            }
    }
}
