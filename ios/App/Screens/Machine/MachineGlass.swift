import SwiftUI
import UIKit

/// The glass of the machine's side: the thread out of focus behind it, and
/// where the rows part, clear, with the work seen through it.
///
/// Core Animation draws all of it, as at history's (`BackdropView`): a
/// frame changes one strip that says how soft each line of the screen is.
struct MachineGlass: View {
    let motion: MachineMotion

    var body: some View {
        Glass(holes: motion.rows.holes(arrived: motion.arrival.progress), presence: motion.arrival.progress)
    }

    private struct Glass: UIViewRepresentable {
        let holes: [GlassHole]
        let presence: CGFloat

        func makeUIView(context: Context) -> MachineGlassView { MachineGlassView() }
        func updateUIView(_ view: MachineGlassView, context: Context) { view.show(holes, presence: presence) }
    }
}

private final class MachineGlassView: UIView {
    private let blur = VariableBlur()
    private let veil = CALayer()
    private var holes: [GlassHole] = []
    private var presence: CGFloat = 0

    private static let radius: CGFloat = 18
    /// How the blur falls off at a gap's edge: points outside it, softness.
    private static let edge: [(out: CGFloat, soft: CGFloat)] = [(-10, 0), (4, 4 / 18), (12, 8 / 18), (24, 13 / 18), (40, 1)]
    /// How soft lines are that were read already, by their distance to the
    /// gap's upper edge.
    private static let older: [(out: CGFloat, soft: CGFloat)] = [(-150, 0), (-62, 3 / 18), (-26, 9 / 18), (0, 1)]

    init() {
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        blur.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        addSubview(blur)
        veil.actions = ["contents": NSNull(), "bounds": NSNull(), "position": NSNull(), "opacity": NSNull()]
        layer.addSublayer(veil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func layoutSubviews() {
        super.layoutSubviews()
        veil.frame = bounds
        draw()
    }

    func show(_ holes: [GlassHole], presence: CGFloat) {
        guard holes != self.holes || presence != self.presence else { return }
        (self.holes, self.presence) = (holes, presence)
        draw()
    }

    private func draw() {
        guard bounds.height > 0 else { return }
        blur.radius = Self.radius * presence
        blur.softness = strip { hole, y in
            let soft = Self.level(max(hole.from - y, y - hole.to), Self.edge)
            guard hole.fades > 0 else { return soft }
            // On a small phone the gap is lower, and so is what goes soft.
            let share = min(1, max(0.1, (hole.to - hole.from) / 312))
            return max(soft, hole.fades * Self.level((hole.from - y) / share, Self.older))
        } pixel: { (0, $0) }
        veil.contents = strip { hole, y in max(hole.from - y, y - hole.to).ramp(0, 24) } pixel: { soft in
            let cover = 0.4 * soft
            return (35 / 255 * cover, cover)
        }
        veil.opacity = Float(presence)
    }

    /// A line's value: soft but for the holes, each as far as it is clear.
    private func strip(_ soft: (GlassHole, CGFloat) -> CGFloat, pixel: (CGFloat) -> (grey: CGFloat, alpha: CGFloat)) -> CGImage? {
        Strip.image(length: Int(bounds.height), isUpright: true) { place in
            let y = place * bounds.height
            return pixel(holes.reduce(1) { min($0, 1 - $1.clear * (1 - soft($1, y))) })
        }
    }

    private static func level(_ out: CGFloat, _ stops: [(out: CGFloat, soft: CGFloat)]) -> CGFloat {
        guard out > stops[0].out else { return stops[0].soft }
        for (a, b) in zip(stops, stops.dropFirst()) where out < b.out {
            return .mix(a.soft, b.soft, (out - a.out) / (b.out - a.out))
        }
        return stops[stops.count - 1].soft
    }
}
