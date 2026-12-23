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
        veil.actions = ["contents": NSNull(), "bounds": NSNull(), "position": NSNull()]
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
        let soft = { [focus, height = bounds.height] (y: CGFloat) in
            max(focus.from - y * height, y * height - focus.to).ramp(0, 28)
        }
        blur.softness = Strip.image(length: Int(bounds.height), isUpright: true) { (0, soft($0)) }
        veil.contents = Strip.image(length: Int(bounds.height), isUpright: true) { y in
            let cover = 0.5 * soft(y)
            return (12 / 255 * cover, cover)
        }
    }
}
