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

/// Every colour the app uses. Colour means whose turn it is: only the hue
/// moves between the four state colours; lightness and chroma stay put.
nonisolated enum Palette {
    // State hues.
    static let blue = Color(oklch: 0.78, 0.12, 245)    // the agent is working or driving
    static let amber = Color(oklch: 0.80, 0.12, 75)    // the user's turn
    static let green = Color(oklch: 0.78, 0.12, 155)   // done
    static let red = Color(oklch: 0.72, 0.12, 25)      // failed or destructive

    // Neutrals.
    static let background = Color(hex: 0x0A0A0B)
    static let machineBackground = Color(hex: 0x050506)
    static let card = Color(hex: 0x141416)
    static let userBubble = Color(hex: 0x1F1F23)
    static let field = Color(hex: 0x1C1C1F)
    static let avatar = Color(hex: 0x2A2A2E)
    static let well = Color(hex: 0x111113)
    static let text = Color(hex: 0xF2F2F3)
    static let onPrimary = Color(hex: 0x0A0A0B)

    /// Text at one of the prototype's opacities.
    static func text(_ opacity: Double) -> Color { text.opacity(opacity) }

    static let secondaryText = text(0.5)
    static let tertiaryText = text(0.4)
    static let quietFill = Color.white.opacity(0.08)
    static let secondaryFill = Color.white.opacity(0.10)
    static let hairline = Color.white.opacity(0.10)
}

/// A colour family per turn. `idle` is neutral.
extension Tone {
    var color: Color {
        switch self {
        case .agent: Palette.blue
        case .user: Palette.amber
        case .done: Palette.green
        case .failed: Palette.red
        case .idle: Palette.text(0.3)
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
        case .idle: (Color(oklch: 0.62, 0.08, 250), Color(oklch: 0.55, 0.08, 285))
        }
    }
}
