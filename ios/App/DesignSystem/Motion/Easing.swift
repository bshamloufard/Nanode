import CoreGraphics

nonisolated extension CGFloat {
    static func mix(_ a: CGFloat, _ b: CGFloat, _ t: CGFloat) -> CGFloat { a + (b - a) * t }

    /// Held between 0 and 1.
    var unit: CGFloat { Swift.min(1, Swift.max(0, self)) }

    /// 0 at `a`, 1 at `b`, straight in between.
    func ramp(_ a: CGFloat, _ b: CGFloat) -> CGFloat { ((self - a) / (b - a)).unit }

    /// The same, easing at both ends.
    func smooth(_ a: CGFloat, _ b: CGFloat) -> CGFloat {
        let t = ramp(a, b)
        return t * t * (3 - 2 * t)
    }
}
