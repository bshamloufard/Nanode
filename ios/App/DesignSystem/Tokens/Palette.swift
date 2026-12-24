import SwiftUI

/// Converts OKLCH (the space every colour here is written in) to a Display
/// P3 `Color`.
///
/// OKLCH → OKLab → LMS (cubed) → linear sRGB (Björn Ottosson's matrices) →
/// linear Display P3 → gamma encoded with the sRGB transfer function, which
/// Display P3 shares. Working in P3 keeps colours that fall just outside sRGB
/// exact on the phone's display instead of clipping them.
nonisolated enum OKLCH {
    struct Components: Equatable, Sendable {
        var red: Double
        var green: Double
        var blue: Double
    }

    /// - Parameters:
    ///   - l: perceptual lightness, 0...1
    ///   - c: chroma, 0...~0.37
    ///   - h: hue in degrees
    static func displayP3(l: Double, c: Double, h: Double) -> Components {
        let hr = h * .pi / 180
        let a = c * cos(hr)
        let b = c * sin(hr)

        let l_ = l + 0.3963377774 * a + 0.2158037573 * b
        let m_ = l - 0.1055613458 * a - 0.0638541728 * b
        let s_ = l - 0.0894841775 * a - 1.2914855480 * b
        let ll = l_ * l_ * l_
        let mm = m_ * m_ * m_
        let ss = s_ * s_ * s_

        // Linear sRGB (may be outside 0...1 for colours outside its gamut).
        let r = 4.0767416621 * ll - 3.3077115913 * mm + 0.2309699292 * ss
        let g = -1.2684380046 * ll + 2.6097574011 * mm - 0.3413193965 * ss
        let bl = -0.0041960863 * ll - 0.7034186147 * mm + 1.7076147010 * ss

        // Linear sRGB → linear Display P3 (both D65).
        let pr = 0.8224621 * r + 0.1775380 * g + 0.0000000 * bl
        let pg = 0.0331941 * r + 0.9668058 * g + 0.0000000 * bl
        let pb = 0.0170827 * r + 0.0723974 * g + 0.9105199 * bl

        return Components(red: encode(pr), green: encode(pg), blue: encode(pb))
    }

    /// The sRGB transfer function (also Display P3's), clamped to the gamut.
    private static func encode(_ x: Double) -> Double {
        let v = min(max(x, 0), 1)
        return v <= 0.0031308 ? 12.92 * v : 1.055 * pow(v, 1 / 2.4) - 0.055
    }
}

extension Color {
    /// A colour given in OKLCH: `oklch(0.72 0.15 250)`.
    nonisolated init(oklch l: Double, _ c: Double, _ h: Double, opacity: Double = 1) {
        let p = OKLCH.displayP3(l: l, c: c, h: h)
        self.init(.displayP3, red: p.red, green: p.green, blue: p.blue, opacity: opacity)
    }

    /// A neutral: an OKLCH lightness and no chroma at all.
    nonisolated init(grey l: Double, opacity: Double = 1) {
        self.init(oklch: l, 0, 0, opacity: opacity)
    }

    /// A colour from a 0xRRGGBB literal in sRGB. For sample content only:
    /// the app's own colours are written in OKLCH, below.
    nonisolated init(hex: UInt32, opacity: Double = 1) {
        self.init(
            .sRGB,
            red: Double((hex >> 16) & 0xFF) / 255,
            green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255,
            opacity: opacity
        )
    }
}

/// Every colour the app uses, and the only file a colour is written in.
/// The rules are in `docs/ios-colour.md`. In short:
///
/// - Grey is the material. Places and text are solid neutrals with no
///   chroma, written as an OKLCH lightness. Nearer is lighter.
/// - Hue is a signal. It says whose turn it is or how something ended
///   (`Tone.color`), and it goes on a mark (a dot, a glyph, a sign): never
///   on a surface, an outline or a sentence.
/// - Nothing glows, and a gradient only ever hides something.
///
/// Screens name a role (`textSecondary`, `fill`, `tone.color`), never a hue
/// and never an opacity of their own.
nonisolated enum Palette {
    // MARK: Places
    //
    // Four solid greys, back to front. A place is told from the one behind
    // it by its lightness alone: no border, no shadow, no tint.

    /// What panels slide over. The terminal sits directly on it.
    static let backdrop = Color(grey: 0.115)
    /// A panel or a system sheet; and a well, which shows it through a card.
    static let background = Color(grey: 0.145)
    /// A card on a panel.
    static let card = Color(grey: 0.20)
    /// One step nearer than a card: a text field, the user's own words, a
    /// thumbnail's plate.
    static let raised = Color(grey: 0.25)
    /// What the work on the machine's side stands on, behind the glass:
    /// dark as a screen that is off.
    static let pit = Color(red: 11 / 255, green: 11 / 255, blue: 12 / 255)

    // MARK: Text
    //
    // Five solid greys and no others. Each keeps a contrast floor (APCA Lc,
    // in the comment) on `raised`, the lightest place text sits on, so it
    // holds on every place behind that.

    /// Lc 97. Titles, and what is being read.
    static let text = Color(grey: 0.96)
    /// Lc 76. Long reading text and values: just under full strength.
    static let textStrong = Color(grey: 0.86)
    /// Lc 61. Supporting lines: subtitles, details.
    static let textSecondary = Color(grey: 0.78)
    /// Lc 46. Labels, captions, placeholders.
    static let textTertiary = Color(grey: 0.69)
    /// Lc 31. Chevrons, disabled marks, hints.
    static let textFaint = Color(grey: 0.59)
    /// Text and glyphs on the light fill of a primary action.
    static let onPrimary = Color(grey: 0.145)

    // MARK: Overlays
    //
    // The only translucent colours: white, or a card's grey, laid over
    // whatever is there. For controls and lines that must work on every place and on
    // glass, where a solid grey would be wrong on all but one of them.

    /// The trackpad: a surface to touch, with nothing on it to read.
    static let padFill = Color.white.opacity(0.045)
    /// A pressed or selected row, a panel inside a card or a sheet.
    static let fillQuiet = Color.white.opacity(0.06)
    /// Chips, keys, secondary buttons.
    static let fill = Color.white.opacity(0.10)
    /// The pressed or switched-on state of `fill`.
    static let fillStrong = Color.white.opacity(0.18)
    /// Dividers, and the edge of imagery. Drawn one pixel wide.
    static let hairline = Color.white.opacity(0.10)
    /// Smokes the one piece of glass that floats over pictures: a card's
    /// grey.
    static let shade = card.opacity(0.75)
    /// The groove a thumb slides in, on glass.
    static let trough = Color.black.opacity(0.28)
    /// The grey laid over what is out of focus, as a white level: Core
    /// Animation takes it premultiplied, at each place's own opacity.
    static let glassGrey: CGFloat = 12 / 255

    // MARK: A diff's rows
    //
    // The only surfaces with a hue. A run of added or removed lines sits on
    // a solid dark tint of the done or failed hue: here the tint is the data.

    static let rowAdded = Color(oklch: 0.23, 0.035, Signal.greenHue)
    static let rowRemoved = Color(oklch: 0.22, 0.04, Signal.redHue)
}

/// The four signal hues, one colour each. Private on purpose: a screen
/// reaches a hue only through the tone it stands for (`Tone.color`).
///
/// Each sits near its hue's own natural lightness, so red stays red and
/// amber stays amber; all four clear Lc 45 on `raised` as a glyph.
private nonisolated enum Signal {
    static let blueHue: Double = 250
    static let amberHue: Double = 72
    static let greenHue: Double = 152
    static let redHue: Double = 23

    static let blue = Color(oklch: 0.72, 0.15, blueHue)
    static let amber = Color(oklch: 0.80, 0.15, amberHue)
    static let green = Color(oklch: 0.73, 0.15, greenHue)
    static let red = Color(oklch: 0.70, 0.19, redHue)
}

/// The terminal's colours.
///
/// A terminal is content: programs colour their own output, so its table
/// holds hues the app's own surfaces never use (magenta, cyan). They are cut
/// from the same cloth all the same, in place of an emulator's stock neon:
/// the four signals where the hue is shared, their lightness and chroma
/// where it is not, and the app's greys for the rest.
nonisolated enum TerminalPalette {
    /// The place the terminal sits on, so it has no edge of its own.
    static let background = Palette.backdrop
    /// Output is long reading text.
    static let foreground = Palette.textStrong
    static let caret = Palette.textStrong
    static let selection = Palette.raised

    /// The sixteen ANSI colours, in order: black, red, green, yellow, blue,
    /// magenta, cyan, white, then the same eight again, bright. A bright
    /// colour is lighter and a little calmer. Every one is inside sRGB,
    /// which is all the emulator's table holds.
    static let ansi: [Color] = [
        Palette.card,
        Signal.red,
        Signal.green,
        Signal.amber,
        Signal.blue,
        Color(oklch: 0.74, 0.14, 330),
        Color(oklch: 0.78, 0.11, 205),
        Palette.textStrong,

        Palette.textFaint,
        Color(oklch: 0.77, 0.13, Signal.redHue),
        Color(oklch: 0.80, 0.13, Signal.greenHue),
        Color(oklch: 0.87, 0.10, Signal.amberHue),
        Color(oklch: 0.79, 0.11, Signal.blueHue),
        Color(oklch: 0.81, 0.12, 330),
        Color(oklch: 0.85, 0.09, 205),
        Palette.text,
    ]
}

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

extension Tone {
    /// The tone's signal, for a mark: a dot, a glyph, a sign. Never a
    /// surface, an outline or a sentence. `idle` has no hue.
    var color: Color {
        switch self {
        case .agent: Signal.blue
        case .user: Signal.amber
        case .done: Signal.green
        case .failed: Signal.red
        case .idle: Palette.textFaint
        }
    }
}
