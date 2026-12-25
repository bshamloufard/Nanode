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
    /// The veil where the glass is whole: its grey, and how dense.
    private static let grey: CGFloat = 35 / 255
    private static let density: CGFloat = 0.4

    init() {
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        blur.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        addSubview(blur)
        veil.stopImplicitAnimations()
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
        (blur.softness, veil.contents) = Strip.glass(
            height: bounds.height, grey: Self.grey, density: Self.density
        ) { [holes] in holes.glass(at: $0) }
        veil.opacity = Float(presence)
    }
}
