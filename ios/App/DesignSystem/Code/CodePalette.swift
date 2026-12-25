import SwiftUI
import UIKit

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

/// The colours as the text itself takes them. A page of code has one for
/// every word, so each is worked out once.
extension CodePalette {
    static func ink(_ kind: SyntaxKind) -> UIColor { kinds[kind] ?? ink(.plain) }
    static func ink(_ tone: CodeTone) -> UIColor { tones[tone] ?? UIColor(plain) }
    static func sign(_ tone: CodeTone) -> UIColor? { signs[tone] }
    /// The terminal's sixteen.
    static let ansi = TerminalPalette.ansi.map { UIColor($0) }

    private static let kinds = Dictionary(uniqueKeysWithValues: SyntaxKind.allCases.map { ($0, UIColor(color($0))) })
    private static let tones = Dictionary(uniqueKeysWithValues: CodeTone.allCases.map { ($0, UIColor($0.foreground)) })
    private static let signs = Dictionary(
        uniqueKeysWithValues: CodeTone.allCases.compactMap { tone in
            tone.sign.map { (tone, UIColor($0)) }
        })
}

extension CodeTone {
    var foreground: Color {
        switch self {
        case .plain, .context, .added, .removed: Palette.textStrong
        case .header, .command: Palette.text
        case .hunk, .output: Palette.textTertiary
        }
    }

    /// The colour of the line's sign ("+", "-"), where it has one.
    var sign: Color? {
        switch self {
        case .added: Tone.done.color
        case .removed: Tone.failed.color
        case .command: Palette.textFaint
        case .plain, .context, .hunk, .header, .output: nil
        }
    }

    var background: Color? {
        switch self {
        case .plain, .context, .header, .command, .output: nil
        case .added: Palette.rowAdded
        case .removed: Palette.rowRemoved
        case .hunk: Palette.card
        }
    }
}
