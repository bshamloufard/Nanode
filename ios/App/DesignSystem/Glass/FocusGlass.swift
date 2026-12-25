import UIKit

/// Lies over a diff and leaves what is being read in focus.
final class FocusGlass: UIView {
    private let blur = VariableBlur()
    private let veil = CALayer()
    private var focus = FileFocus()
    private var frames: Frames?

    init() {
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        blur.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        blur.radius = 3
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

    override func willMove(toWindow window: UIWindow?) {
        super.willMove(toWindow: window)
        if window == nil { rest() }
    }

    func turn(to line: CGFloat, of tops: [CGFloat]) {
        let last = focus
        focus.turn(to: line, of: tops, height: bounds.height, still: UIAccessibility.isReduceMotionEnabled)
        if focus != last { draw() }
        if !focus.isAtRest, frames == nil { frames = Frames { [weak self] in self?.step($0) } }
    }

    private func step(_ seconds: CGFloat) {
        focus.step(seconds)
        draw()
        if focus.isAtRest { rest() }
    }

    private func rest() {
        frames?.stop()
        frames = nil
    }

    private func draw() {
        guard bounds.height > 0 else { return }
        (blur.softness, veil.contents) = Strip.glass(
            height: bounds.height, grey: Palette.glassGrey, density: Self.density
        ) { [focus] y in
            let soft = max(focus.from - y, y - focus.to).ramp(0, 28)
            return (soft, soft)
        }
    }

    /// How dense the grey is over what is not read.
    private static let density: CGFloat = 0.5
}
