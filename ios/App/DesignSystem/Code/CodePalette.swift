import SwiftUI

/// The colours of code in the reader (decision 0028).
///
/// Code is content, as the terminal's output is: its colours say what a
/// word is, not how the app is doing. They are the terminal's hues at the
/// terminal's bright lightness, a little calmer again, because a page of
/// code is read for minutes, not glanced at. Plain code is the long-reading
/// grey and comments step back to the supporting grey, still the floor for
/// text that must be read; no span is bold, italic or on a fill. Every
/// colour clears APCA Lc 60 on `background`.
nonisolated enum CodePalette {
    static let plain = Palette.textStrong

    static func color(_ kind: SyntaxKind) -> Color {
        switch kind {
        case .keyword: magenta
        case .meta: Color(oklch: 0.78, 0.07, 330)
        case .string: Color(oklch: 0.80, 0.10, Signal.greenHue)
        case .number, .constant: Color(oklch: 0.84, 0.09, Signal.amberHue)
        case .comment: Palette.textSecondary
        case .type, .property: Color(oklch: 0.82, 0.08, 205)
        case .function, .tag: Color(oklch: 0.80, 0.10, Signal.blueHue)
        }
    }

    private static let magenta = Color(oklch: 0.79, 0.11, 330)
}
