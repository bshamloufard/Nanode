import SwiftUI

/// Converts OKLCH (the prototype's colour space) to a Display P3 `Color`.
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

        // Linear sRGB (may be outside 0...1 for out-of-gamut colours).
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
    /// A colour given in OKLCH, as the prototype writes them: `oklch(0.78 0.12 245)`.
    nonisolated init(oklch l: Double, _ c: Double, _ h: Double, opacity: Double = 1) {
        let p = OKLCH.displayP3(l: l, c: c, h: h)
        self.init(.displayP3, red: p.red, green: p.green, blue: p.blue, opacity: opacity)
    }

    /// A colour from a 0xRRGGBB literal in sRGB.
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

/// Every colour the app uses. The brand is monochrome (silver on
/// graphite, as on the app icon), so every neutral is a true grey. Colour
/// means whose turn it is: only the hue moves between the four state
/// colours; lightness and chroma stay put.
///
/// Screens name a role (`textSecondary`, `fill`, `wash(of:)`), never an
/// opacity of their own.
nonisolated enum Palette {
    // State hues.
    static let blue = Color(oklch: 0.78, 0.12, 245)    // the agent is working or driving
    static let amber = Color(oklch: 0.80, 0.12, 75)    // the user's turn
    static let green = Color(oklch: 0.78, 0.12, 155)   // done
    static let red = Color(oklch: 0.72, 0.12, 25)      // failed or destructive

    // The brand's silver: the two ends of the mark's fill on the app icon.
    static let silverLight = Color(hex: 0xFFFFFF)
    static let silverDark = Color(hex: 0x8C8C8C)

    // Layers, back to front (see `Tokens.swift`).
    /// What panels slide over; the thread list sits on it.
    static let backdrop = Color(hex: 0x050505)
    /// A panel or a sheet.
    static let background = Color(hex: 0x0A0A0A)
    /// A card on a surface.
    static let card = Color(hex: 0x141414)
    /// A recess: the machine's screen before it shows, a code block.
    static let well = Color(hex: 0x111111)
    /// A text field, and the selected row.
    static let field = Color(hex: 0x1C1C1C)
    /// The user's own words, and a thumbnail's plate.
    static let raised = Color(hex: 0x202020)
    /// The tint that darkens a glass sheet enough to read on.
    static let sheetTint = Color(hex: 0x1C1C1C, opacity: 0.7)

    // Text: five levels and no others.
    static let text = Color(hex: 0xF2F2F2)
    /// Long reading text and values: just under full strength.
    static let textStrong = text.opacity(0.8)
    /// Supporting lines: subtitles, details.
    static let textSecondary = text.opacity(0.6)
    /// Labels, captions, placeholders.
    static let textTertiary = text.opacity(0.45)
    /// Chevrons, disabled marks, hints.
    static let textFaint = text.opacity(0.3)
    /// Text and glyphs on the white primary fill.
    static let onPrimary = Color(hex: 0x0A0A0A)

    // Neutral fills on a surface or on glass.
    /// A pressed row, a panel inside a card or a sheet.
    static let fillQuiet = Color.white.opacity(0.06)
    /// Chips, keys, secondary buttons.
    static let fill = Color.white.opacity(0.10)
    /// The pressed or switched-on state of `fill`.
    static let fillStrong = Color.white.opacity(0.18)
    /// Dividers and neutral outlines.
    static let hairline = Color.white.opacity(0.10)
    /// What dims the screen behind a sheet or an opened panel.
    static let scrim = Color.black.opacity(0.5)

    /// A state colour as a soft background (a notice, a tinted button).
    static func wash(of color: Color, pressed: Bool = false) -> Color {
        color.opacity(pressed ? 0.24 : 0.12)
    }

    /// A state colour as a one-point outline.
    static func outline(of color: Color) -> Color { color.opacity(0.45) }
}

/// A colour family per turn. `idle` is neutral.
extension Tone {
    var color: Color {
        switch self {
        case .agent: Palette.blue
        case .user: Palette.amber
        case .done: Palette.green
        case .failed: Palette.red
        case .idle: Palette.textFaint
        }
    }

    /// The two hues of the ambient glow for this state (the prototype's
    /// `stateHue` and `stateHue2`).
    var glowColors: (Color, Color) {
        switch self {
        case .agent: (Palette.blue, Color(oklch: 0.68, 0.12, 270))
        case .user: (Palette.amber, Color(oklch: 0.70, 0.12, 50))
        case .done: (Palette.green, Color(oklch: 0.72, 0.10, 185))
        case .failed: (Palette.red, Color(oklch: 0.62, 0.12, 5))
        // Nobody's turn: the brand's own silver, no hue.
        case .idle: (Palette.silverDark, Color(hex: 0x5A5A5A))
        }
    }
}
