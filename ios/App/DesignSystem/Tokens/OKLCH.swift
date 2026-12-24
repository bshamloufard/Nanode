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
