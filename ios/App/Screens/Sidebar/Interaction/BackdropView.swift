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
        blur.softness = switch look {
        case .leading: Self.slope
        case .even: Self.level
        case .rising: Self.rise
        }
        if look == .rising { veil.contents = Self.shade }
        if look != .leading {
            dimmer.backgroundColor = UIColor(white: 0.2, alpha: 1).cgColor
            dimmer.compositingFilter = "darkenBlendMode"
            layer.addSublayer(dimmer)
        }
        for layer in [dimmer, veil] {
            layer.actions = ["contents": NSNull(), "backgroundColor": NSNull(), "bounds": NSNull(), "position": NSNull(), "opacity": NSNull()]
        }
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
            blur.radius = progress * 8
            veil.backgroundColor = UIColor(white: Self.grey, alpha: 0.44 * progress).cgColor
        case .rising:
            blur.radius = progress * 11
            veil.opacity = Float(progress)
        }
    }

    /// The blur's radius at the left edge, as a share of the width.
    private static let softness: CGFloat = 50 / 664
    private static let grey: CGFloat = 12 / 255

    /// How the radius falls across the width, as opacity: to about a quarter at the right.
    private static let slope = Strip.image { x in (0, 1 - 0.73 * x) }
    private static let level = Strip.image { _ in (0, 1) }
    /// A third of it at the top, all of it in the lowest part.
    private static let rise = Strip.image(isUpright: true) { y in (0, 0.35 + 0.65 * low(y)) }
    private static let shade = Strip.image(isUpright: true) { y in
        let cover = 0.3 + 0.32 * low(y)
        return (grey * cover, cover)
    }
    private static func low(_ y: CGFloat) -> CGFloat { min(1, max(0, (y - 0.22) / 0.58)) }
}

/// The same for SwiftUI, which may animate how far it has come.
struct Mist: View, Animatable {
    var open: CGFloat
    var look = BackdropView.Look.even

    var animatableData: CGFloat {
        get { open }
        set { open = newValue }
    }

    var body: some View { Layer(open: open, look: look) }

    private struct Layer: UIViewRepresentable {
        let open: CGFloat
        let look: BackdropView.Look

        func makeUIView(context: Context) -> BackdropView { BackdropView(look) }
        func updateUIView(_ view: BackdropView, context: Context) { view.progress = min(1, max(0, open)) }
    }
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

/// What is behind it out of focus, as far as `softness` says at each place.
///
/// It is Core Animation's variable blur, which is not public API
/// (`CAFilter`). Where it is missing, the system's blur fades in instead.
final class VariableBlur: UIVisualEffectView {
    /// The layer that holds the filter: the effect view's backdrop.
    private var backdrop: CALayer? { subviews.first?.layer }
    private let isVariable: Bool

    /// The blur where the strip is opaque.
    var radius: CGFloat = 0 {
        didSet {
            guard radius != oldValue else { return }
            // The layer holds its own copy of the filter: change that one.
            if isVariable { backdrop?.setValue(radius, forKeyPath: "filters.variableBlur.inputRadius") } else { alpha = min(1, radius / 14) }
        }
    }

    /// How much of the radius there is, as opacity.
    var softness: CGImage? {
        didSet { if isVariable { backdrop?.setValue(softness, forKeyPath: "filters.variableBlur.inputMaskImage") } }
    }

    init() {
        let filter = Self.makeFilter()
        isVariable = filter != nil
        super.init(effect: UIBlurEffect(style: .regular))
        guard let filter else { return }
        filter.setValue(true, forKey: "inputNormalizeEdges")
        backdrop?.filters = [filter]
        // The system blur's own tint and grain.
        for view in subviews.dropFirst() { view.alpha = 0 }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        // What is nearly in focus needs the screen's own pixels.
        if isVariable, let window { backdrop?.setValue(window.traitCollection.displayScale, forKey: "scale") }
    }

    private static func makeFilter() -> NSObject? {
        let make = NSSelectorFromString("filterWithType:")
        guard let type = NSClassFromString("CAFilter") as? NSObject.Type, type.responds(to: make) else { return nil }
        return type.perform(make, with: "variableBlur")?.takeUnretainedValue() as? NSObject
    }
}

/// An image one pixel thick that says how something changes across the
/// width or, upright, down the height.
enum Strip {
    /// `value` gives a grey and its opacity at `x`, 0...1 along. The grey is premultiplied.
    static func image(
        length: Int = 128, isUpright: Bool = false, _ value: (_ x: CGFloat) -> (grey: CGFloat, alpha: CGFloat)
    ) -> CGImage? {
        let length = max(2, length), width = isUpright ? 1 : length
        var pixels = [UInt8](repeating: 0, count: length * 4)
        for i in 0..<length {
            let (grey, alpha) = value(CGFloat(i) / CGFloat(length - 1))
            let g = UInt8((grey * 255).rounded())
            pixels.replaceSubrange(i * 4..<i * 4 + 4, with: [g, g, g, UInt8((alpha * 255).rounded())])
        }
        guard let data = CGDataProvider(data: Data(pixels) as CFData) else { return nil }
        return CGImage(
            width: width, height: isUpright ? length : 1, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: data, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }
}
