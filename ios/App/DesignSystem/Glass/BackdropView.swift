import SwiftUI
import UIKit

/// The thread going out of focus behind something: behind the list most at
/// the left, under the titles, and least at the right, where it keeps its
/// shapes and glow; behind a panel or a page of words the same all over;
/// behind something to choose from, more towards the bottom.
///
/// Core Animation draws all of it, from the live thread. The app changes
/// three values a frame (a radius, a tint and a scale) and never draws the
/// thread itself, so opening and closing cost the same however long the
/// thread is, and a thread that streams or is replaced is never stale.
final class BackdropView: UIView {
    enum Look { case leading, even, rising }

    private let look: Look
    private let blur = VariableBlur()
    /// Words stand on this one, and a white page in a picture behind them
    /// would swallow them: nothing gets brighter than this, and what is
    /// darker is left as it is.
    private let dimmer = CALayer()
    private let veil = CALayer()

    /// 0 is the thread in focus, 1 the list at rest over it.
    var progress: CGFloat = 0 {
        didSet { if progress != oldValue { apply() } }
    }

    init(_ look: Look = .leading) {
        self.look = look
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        isHidden = true
        blur.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        addSubview(blur)
        blur.softness =
            switch look {
            case .leading: Self.slope
            case .even: Self.level
            case .rising: Self.rise
            }
        if look == .rising { veil.contents = Self.shade }
        if look != .leading {
            dimmer.backgroundColor = UIColor(white: Self.dim, alpha: 1).cgColor
            dimmer.compositingFilter = "darkenBlendMode"
            layer.addSublayer(dimmer)
        }
        for layer in [dimmer, veil] { layer.stopImplicitAnimations() }
        layer.addSublayer(veil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func layoutSubviews() {
        super.layoutSubviews()
        dimmer.frame = bounds
        veil.frame = bounds
        apply()
    }

    private func apply() {
        isHidden = progress <= 0
        guard !isHidden else { return }
        dimmer.opacity = Float(progress)
        switch look {
        case .leading:
            blur.radius = progress * bounds.width * Self.softness
            veil.contents = Veil.image(progress)
        case .even:
            blur.radius = progress * Self.evenBlur
            veil.backgroundColor = UIColor(white: Palette.glassGrey, alpha: Self.evenVeil * progress).cgColor
        case .rising:
            blur.radius = progress * Self.risingBlur
            veil.opacity = Float(progress)
        }
    }

    /// Behind words: the radius, how dense the grey over it is, and the
    /// brightest anything may be.
    private static let evenBlur: CGFloat = 8
    private static let evenVeil: CGFloat = 0.44
    private static let dim: CGFloat = 0.2
    /// Behind something to choose from.
    private static let risingBlur: CGFloat = 11

    /// The blur's radius at the left edge, as a share of the width.
    private static let softness: CGFloat = 50 / 664

    /// How the radius falls across the width, as opacity: to about a quarter at the right.
    private static let slope = Strip.image { x in (0, 1 - 0.73 * x) }
    private static let level = Strip.image { _ in (0, 1) }
    /// A third of it at the top, all of it in the lowest part.
    private static let rise = Strip.image(isUpright: true) { y in (0, 0.35 + 0.65 * low(y)) }
    private static let shade = Strip.image(isUpright: true) { y in
        let cover = 0.3 + 0.32 * low(y)
        return (Palette.glassGrey * cover, cover)
    }
    private static func low(_ y: CGFloat) -> CGFloat { ((y - 0.22) / 0.58).unit }
}

/// A very dark translucent material over the blurred thread: it lifts the
/// blacks on the leading side and leaves the trailing side its colour.
/// Fitted to the recordings the sidebar is modelled on.
private enum Veil {
    static func image(_ p: CGFloat) -> CGImage? {
        let rise = 1 - exp(-p * 25)
        return Strip.image { x in
            let cover = 1 - x.smooth(0.50, 0.70 + 0.28 * p)
            let density = 0.26 + 0.34 * p + 0.045 * p * (1 - x.smooth(0, 0.20))
            let light = max(0, 6.6 * rise + 18 * p * (1 - x * 1.75)) * (1 - x.smooth(0.46, 0.63))
            return (light / 255, rise * (0.09 + (density - 0.09) * cover))
        }
    }
}
