import CoreGraphics

/// A clear place in a pane of glass, right across it.
nonisolated struct GlassHole: Sendable, Equatable {
    var from: CGFloat
    var to: CGFloat
    /// 0 is as soft as the glass, 1 all clear.
    var clear: CGFloat
    /// How far its upper part goes soft, for lines that were read already.
    var fades: CGFloat = 0
}

nonisolated extension [GlassHole] {
    /// How the blur falls off at a gap's edge: points outside it, softness.
    private static let edge: [(out: CGFloat, soft: CGFloat)] = [
        (-10, 0), (4, 4 / 18), (12, 8 / 18), (24, 13 / 18), (40, 1),
    ]
    /// How soft lines are that were read already, by their distance to the
    /// gap's upper edge.
    private static let older: [(out: CGFloat, soft: CGFloat)] = [(-150, 0), (-62, 3 / 18), (-26, 9 / 18), (0, 1)]
    /// This far outside, a hole changes nothing.
    private static let reach: CGFloat = 40

    /// How much of the glass's blur there is on the line at `y`, and of the
    /// grey over it: all, but for the holes, each as far as it is clear.
    func glass(at y: CGFloat) -> (blur: CGFloat, veil: CGFloat) {
        var blur: CGFloat = 1, veil: CGFloat = 1
        for hole in self {
            let out = Swift.max(hole.from - y, y - hole.to)
            guard out < Self.reach else { continue }
            var soft = Self.level(out, Self.edge)
            if hole.fades > 0 {
                // On a small phone the gap is lower, and so is what goes soft.
                let share = Swift.min(1, Swift.max(0.1, (hole.to - hole.from) / 312))
                soft = Swift.max(soft, hole.fades * Self.level((hole.from - y) / share, Self.older))
            }
            blur = Swift.min(blur, 1 - hole.clear * (1 - soft))
            veil = Swift.min(veil, 1 - hole.clear * (1 - out.ramp(0, 24)))
        }
        return (blur, veil)
    }

    private static func level(_ out: CGFloat, _ stops: [(out: CGFloat, soft: CGFloat)]) -> CGFloat {
        guard out > stops[0].out else { return stops[0].soft }
        for i in 1..<stops.count where out < stops[i].out {
            let a = stops[i - 1], b = stops[i]
            return .mix(a.soft, b.soft, (out - a.out) / (b.out - a.out))
        }
        return stops[stops.count - 1].soft
    }
}
