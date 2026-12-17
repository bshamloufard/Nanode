import SwiftUI
import simd

/// The status mark's shading palettes, in OKLab.
///
/// A face is shaded along a ramp of four stops (in shadow, deep, bright,
/// pale): exception 6 in `docs/ios-colour.md`. Each palette is one of the signals (blue working,
/// amber your turn, green done, red failed) or a grey, so a mark's colour
/// always has a reason. These are the only colours the mark uses.
nonisolated enum MarkPalette {
    /// In the order of `MarkTone.weights`.
    enum Name: Int, CaseIterable, Sendable {
        case blue, grey, quiet, amber, green, red
    }

    /// A ramp: in shadow, deep, bright, pale. OKLab.
    typealias Ramp = InlineArray<4, SIMD3<Double>>

    static let ramps: InlineArray<6, Ramp> = [
        ramp(lab(hex: 0x5285F8), lab(hex: 0xAAD2FD), lab(hex: 0xDCEEFF)),
        ramp(lch(0.47, 0, 0), lch(0.72, 0, 0), lch(0.93, 0, 0)),
        ramp(lch(0.36, 0, 0), lch(0.50, 0, 0), lch(0.62, 0, 0)),
        ramp(lch(0.66, 0.15, 58), lch(0.84, 0.13, 76), lch(0.95, 0.06, 88)),
        ramp(lch(0.58, 0.15, 152), lch(0.80, 0.14, 152), lch(0.94, 0.07, 152)),
        ramp(lch(0.56, 0.20, 25), lch(0.74, 0.15, 22), lch(0.91, 0.05, 20)),
    ]

    /// The ramp of a mix of palettes: their weighted mean, stop by stop.
    static func ramp(of tone: MarkTone) -> Ramp {
        let w = tone.weights
        let sum = w.sum()
        var out: Ramp = [.zero, .zero, .zero, .zero]
        for n in 0..<6 where w[n] != 0 {
            for j in 0..<4 { out[j] += ramps[n][j] * w[n] }
        }
        let s = sum == 0 ? 1 : sum
        for j in 0..<4 { out[j] /= s }
        return out
    }

    /// The colour `t` of the way along a ramp, as the shader mixes it: 0 is
    /// deep, 0.5 bright, 1 pale, and below 0 is shadow.
    static func color(_ ramp: Ramp, at t: Double) -> Color {
        let lab = if t <= 0 { simd_mix(ramp[1], ramp[0], SIMD3(repeating: min(1, -t / 0.45))) }
            else if t < 0.5 { simd_mix(ramp[1], ramp[2], SIMD3(repeating: t / 0.5)) }
            else { simd_mix(ramp[2], ramp[3], SIMD3(repeating: min(1, (t - 0.5) / 0.5))) }
        return Color(oklch: lab.x, simd_length(SIMD2(lab.y, lab.z)), atan2(lab.z, lab.y) * 180 / .pi)
    }

    /// The shadow stop is the deep one, a step darker and a little calmer.
    private static func ramp(_ deep: SIMD3<Double>, _ bright: SIMD3<Double>, _ pale: SIMD3<Double>) -> Ramp {
        [SIMD3(deep.x - 0.13, deep.y * 0.9, deep.z * 0.9), deep, bright, pale]
    }

    private static func lch(_ l: Double, _ c: Double, _ h: Double) -> SIMD3<Double> {
        let hr = h * Double.pi / 180
        return SIMD3(l, c * cos(hr), c * sin(hr))
    }

    /// An sRGB colour, 0xRRGGBB, in OKLab (Björn Ottosson's matrices).
    private static func lab(hex: UInt32) -> SIMD3<Double> {
        func linear(_ shift: UInt32) -> Double {
            let v = Double((hex >> shift) & 0xFF) / 255
            return v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)
        }
        let rgb = SIMD3(linear(16), linear(8), linear(0))
        let lms = SIMD3(
            simd_dot(SIMD3(0.4122214708, 0.5363325363, 0.0514459929), rgb),
            simd_dot(SIMD3(0.2119034982, 0.6806995451, 0.1073969566), rgb),
            simd_dot(SIMD3(0.0883024619, 0.2817188376, 0.6299787005), rgb))
        let c = SIMD3(cbrt(lms.x), cbrt(lms.y), cbrt(lms.z))
        return SIMD3(
            simd_dot(SIMD3(0.2104542553, 0.7936177850, -0.0040720468), c),
            simd_dot(SIMD3(1.9779984951, -2.4285922050, 0.4505937099), c),
            simd_dot(SIMD3(0.0259040371, 0.7827717662, -0.8086757660), c))
    }
}
