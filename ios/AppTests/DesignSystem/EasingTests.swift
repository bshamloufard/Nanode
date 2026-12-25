import CoreGraphics
import Testing

/// The easing the app moves by hand with, against the formulas it took the
/// place of: the same to the last bit, or something would look different.
struct EasingTests {
    /// Before, between and past both ends.
    private let samples = stride(from: -0.5, through: 1.5, by: 0.0137).map { CGFloat($0) } + [0, 0.5, 1]
    private let spans: [(CGFloat, CGFloat)] = [
        (0, 1), (0, 0.5), (0.42, 0.95), (0, 0.4), (0.2, 1), (0.26, 0.5), (0, 0.24), (0.46, 0.63), (0, 0.20),
    ]

    @Test func rampIsTheOldRamp() {
        func old(_ start: CGFloat, _ end: CGFloat, _ x: CGFloat) -> CGFloat {
            min(1, max(0, (x - start) / (end - start)))
        }
        for (from, to) in spans {
            for x in samples { #expect(x.ramp(from, to) == old(from, to, x)) }
        }
    }

    @Test func smoothIsTheOldSmoothstep() {
        func old(_ start: CGFloat, _ end: CGFloat, _ x: CGFloat) -> CGFloat {
            let t = min(1, max(0, (x - start) / (end - start)))
            return t * t * (3 - 2 * t)
        }
        for (from, to) in spans {
            for x in samples { #expect(x.smooth(from, to) == old(from, to, x)) }
        }
        // The shimmer's band and the panels' fades wrote it for 0...1.
        for x in samples where (0...1).contains(x) { #expect(x.smooth(0, 1) == x * x * (3 - 2 * x)) }
    }

    @Test func mixIsTheOldMix() {
        func old(_ from: CGFloat, _ to: CGFloat, _ share: CGFloat) -> CGFloat { from + (to - from) * share }
        for x in samples { #expect(CGFloat.mix(64, 10, x) == old(64, 10, x)) }
    }

    @Test func unitHoldsBetweenNoneAndAll() {
        for x in samples { #expect(x.unit == min(1, max(0, x))) }
    }
}
