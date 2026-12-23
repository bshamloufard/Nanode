import UIKit

/// The thread going out of focus behind something: behind the list most at
/// the left, under the titles, and least at the right, where it keeps its
/// shapes and glow; behind the header's panel the same all over.
///
/// Core Animation draws all of it, from the live thread. The app changes
/// three values a frame (a radius, a tint and a scale) and never draws the
/// thread itself, so opening and closing cost the same however long the
/// thread is, and a thread that streams or is replaced is never stale.
///
/// The blur is Core Animation's variable blur, which is not public API
/// (`CAFilter`). Where it is missing, the system's blur fades in instead.
final class BackdropView: UIView {
    enum Look { case leading, even }

    private let look: Look
    private let blur = UIVisualEffectView(effect: UIBlurEffect(style: .regular))
    private let veil = CALayer()
    /// The layer that holds the filter: the effect view's backdrop.
    private var backdrop: CALayer? { blur.subviews.first?.layer }
    private let isVariable: Bool

    /// 0 is the thread in focus, 1 the list at rest over it.
    var progress: CGFloat = 0 {
        didSet { if progress != oldValue { apply() } }
    }

    init(_ look: Look = .leading) {
        self.look = look
        let filter = Self.makeFilter()
        isVariable = filter != nil
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        isHidden = true
        blur.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        addSubview(blur)
        if let filter {
            filter.setValue(true, forKey: "inputNormalizeEdges")
            filter.setValue(look == .even ? Self.level : Self.slope, forKey: "inputMaskImage")
            backdrop?.filters = [filter]
            // The system blur's own tint and grain.
            for view in blur.subviews.dropFirst() { view.alpha = 0 }
        }
        veil.actions = ["contents": NSNull(), "backgroundColor": NSNull(), "bounds": NSNull(), "position": NSNull()]
        layer.addSublayer(veil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        // The right side is nearly in focus and needs the screen's own pixels.
        if isVariable, let window { backdrop?.setValue(window.traitCollection.displayScale, forKey: "scale") }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        veil.frame = bounds
        apply()
    }

    private func apply() {
        isHidden = progress <= 0
        guard !isHidden else { return }
        if isVariable {
            // The layer holds its own copy of the filter: change that one.
            backdrop?.setValue(progress * (look == .even ? Self.evenRadius : bounds.width * Self.softness), forKeyPath: "filters.variableBlur.inputRadius")
        } else {
            blur.alpha = progress
        }
        if look == .even {
            veil.backgroundColor = UIColor(white: 12 / 255, alpha: 0.44 * progress).cgColor
        } else {
            veil.contents = Veil.image(progress)
        }
    }

    /// The blur's radius at the left edge, as a share of the width.
    private static let softness: CGFloat = 50 / 664
    private static let evenRadius: CGFloat = 14

    private static func makeFilter() -> NSObject? {
        let make = NSSelectorFromString("filterWithType:")
        guard let type = NSClassFromString("CAFilter") as? NSObject.Type, type.responds(to: make) else { return nil }
        return type.perform(make, with: "variableBlur")?.takeUnretainedValue() as? NSObject
    }

    /// How the radius falls across the width, as opacity: to about a quarter at the right.
    private static let slope = Strip.image { x in (0, 1 - 0.73 * x) }
    private static let level = Strip.image { _ in (0, 1) }
}

/// A very dark translucent material over the blurred thread: it lifts the
/// blacks on the leading side and leaves the trailing side its colour.
/// Fitted to the recordings the sidebar is modelled on.
private enum Veil {
    static func image(_ p: CGFloat) -> CGImage? {
        let rise = 1 - exp(-p * 25)
        return Strip.image { x in
            let cover = 1 - smoothstep(0.50, 0.70 + 0.28 * p, x)
            let density = 0.26 + 0.34 * p + 0.045 * p * (1 - smoothstep(0, 0.20, x))
            let light = max(0, 6.6 * rise + 18 * p * (1 - x * 1.75)) * (1 - smoothstep(0.46, 0.63, x))
            return (light / 255, rise * (0.09 + (density - 0.09) * cover))
        }
    }

    private static func smoothstep(_ from: CGFloat, _ to: CGFloat, _ x: CGFloat) -> CGFloat {
        let t = min(1, max(0, (x - from) / (to - from)))
        return t * t * (3 - 2 * t)
    }
}

/// An image one pixel high that says how something changes across the width.
private enum Strip {
    /// `value` gives a grey and its opacity at `x`, 0...1 across. The grey is premultiplied.
    static func image(_ value: (_ x: CGFloat) -> (grey: CGFloat, alpha: CGFloat)) -> CGImage? {
        let width = 128
        var pixels = [UInt8](repeating: 0, count: width * 4)
        for i in 0..<width {
            let (grey, alpha) = value(CGFloat(i) / CGFloat(width - 1))
            let g = UInt8((grey * 255).rounded())
            pixels.replaceSubrange(i * 4..<i * 4 + 4, with: [g, g, g, UInt8((alpha * 255).rounded())])
        }
        guard let data = CGDataProvider(data: Data(pixels) as CFData) else { return nil }
        return CGImage(
            width: width, height: 1, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: data, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }
}
