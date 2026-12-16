import SwiftUI
import UIKit

// The indicators that loop for as long as they are on screen (a pulsing
// dot, a ringing dot, the thinking shimmer, the edge hint), run by Core
// Animation.
//
// SwiftUI's repeating animations (`phaseAnimator`, `keyframeAnimator`)
// update the view graph on the main thread every frame they are on screen:
// at 120 Hz, a frame's work 120 times a second, forever, for a dot. A
// swipe then shares the main thread with them and drops frames. Here each
// loop is handed to Core Animation once, as a repeating animation the
// render server plays by itself: the main thread does nothing per frame.
// See docs/ios-motion.md.

/// A view whose layers carry one repeating animation. It adds the loop
/// when it is in a window and has a size, and again when its size changes;
/// the loop keeps running across the app going to the background.
class LoopView: UIView {
    private var loopSize: CGSize = .zero

    override init(frame: CGRect) {
        super.init(frame: frame)
        isUserInteractionEnabled = false
        isAccessibilityElement = false
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Lays out the layers for `bounds` and adds their animations.
    func startLoop() {}

    /// The loop's layers, for taking their animations off.
    var loopLayers: [CALayer] { [] }

    /// Starts the loop again, from its beginning: for a new colour or timing.
    func restartLoop() {
        loopSize = .zero
        setNeedsLayout()
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { restartLoop() }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard window != nil, bounds.size != loopSize, bounds.width > 0, bounds.height > 0 else { return }
        loopSize = bounds.size
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for layer in loopLayers { layer.removeAllAnimations() }
        startLoop()
        CATransaction.commit()
    }

    /// A repeating animation that survives the app going to the background.
    static func forever(_ animation: CAAnimation) -> CAAnimation {
        animation.repeatCount = .infinity
        animation.isRemovedOnCompletion = false
        return animation
    }
}

// MARK: - A pulsing dot

/// The pulse of `StatusDot`: opacity 1 → .35 and scale 1 → .8 and back,
/// eased, a whole `period` for the round trip.
struct PulsingDot: UIViewRepresentable {
    var color: Color
    var period: Double

    func makeUIView(context: Context) -> PulsingDotView { PulsingDotView() }

    func updateUIView(_ view: PulsingDotView, context: Context) {
        view.set(color: UIColor(color), period: period)
    }
}

final class PulsingDotView: LoopView {
    private let dot = CALayer()
    private var period: Double = 1.4

    override init(frame: CGRect) {
        super.init(frame: frame)
        layer.addSublayer(dot)
    }

    func set(color: UIColor, period: Double) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        dot.backgroundColor = color.cgColor
        CATransaction.commit()
        if period != self.period {
            self.period = period
            restartLoop()
        }
    }

    override var loopLayers: [CALayer] { [dot] }

    override func startLoop() {
        dot.frame = bounds
        dot.cornerRadius = min(bounds.width, bounds.height) / 2
        let opacity = CABasicAnimation(keyPath: "opacity")
        opacity.fromValue = 1
        opacity.toValue = 0.35
        let scale = CABasicAnimation(keyPath: "transform.scale")
        scale.fromValue = 1
        scale.toValue = 0.8
        let pulse = CAAnimationGroup()
        pulse.animations = [opacity, scale]
        pulse.duration = period / 2
        pulse.autoreverses = true
        pulse.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
        dot.add(Self.forever(pulse), forKey: "pulse")
    }
}

// MARK: - A ringing dot's ring

/// The ring of `RingingDot`: a disc of the dot's size that grows by
/// `growth` points across and fades from .55, over 1.6 s, again and again.
struct Ring: UIViewRepresentable {
    var color: Color
    var growth: CGFloat

    func makeUIView(context: Context) -> RingView { RingView() }

    func updateUIView(_ view: RingView, context: Context) {
        view.set(color: UIColor(color), growth: growth)
    }
}

final class RingView: LoopView {
    private let ring = CALayer()
    private var growth: CGFloat = 0

    override init(frame: CGRect) {
        super.init(frame: frame)
        layer.addSublayer(ring)
    }

    func set(color: UIColor, growth: CGFloat) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        ring.backgroundColor = color.cgColor
        CATransaction.commit()
        if growth != self.growth {
            self.growth = growth
            restartLoop()
        }
    }

    override var loopLayers: [CALayer] { [ring] }

    override func startLoop() {
        ring.frame = bounds
        ring.cornerRadius = min(bounds.width, bounds.height) / 2
        ring.opacity = 0
        let scale = CABasicAnimation(keyPath: "transform.scale")
        scale.fromValue = 1
        scale.toValue = 1 + growth / max(1, bounds.width)
        let opacity = CABasicAnimation(keyPath: "opacity")
        opacity.fromValue = 0.55
        opacity.toValue = 0
        let ringing = CAAnimationGroup()
        ringing.animations = [scale, opacity]
        ringing.duration = 1.6
        // A cubic keyframe between two values: a gentle ease in and out
        // (slope ½ at both ends).
        ringing.timingFunction = CAMediaTimingFunction(controlPoints: 1 / 3, 1 / 6, 2 / 3, 5 / 6)
        ring.add(Self.forever(ringing), forKey: "ring")
    }
}

// MARK: - The thinking shimmer's band

/// The band of `ShimmerText`: `stops` across 60% of the width, sweeping
/// from just off the leading edge to just past the trailing one in 1.6 s,
/// at an even speed, again and again.
struct ShimmerBand: UIViewRepresentable {
    var stops: [Gradient.Stop]

    func makeUIView(context: Context) -> ShimmerBandView { ShimmerBandView(stops: stops) }

    func updateUIView(_ view: ShimmerBandView, context: Context) {}
}

final class ShimmerBandView: LoopView {
    private let band = CAGradientLayer()

    init(stops: [Gradient.Stop]) {
        super.init(frame: .zero)
        band.startPoint = CGPoint(x: 0, y: 0.5)
        band.endPoint = CGPoint(x: 1, y: 0.5)
        band.colors = stops.map { UIColor($0.color).cgColor }
        band.locations = stops.map { NSNumber(value: Double($0.location)) }
        layer.addSublayer(band)
    }

    override var loopLayers: [CALayer] { [band] }

    override func startLoop() {
        let w = bounds.width
        band.frame = CGRect(x: 0, y: 0, width: w * 0.6, height: bounds.height)
        let sweep = CABasicAnimation(keyPath: "transform.translation.x")
        sweep.fromValue = -w * 0.6
        sweep.toValue = w * 1.2
        sweep.duration = 1.6
        sweep.timingFunction = CAMediaTimingFunction(name: .linear)
        band.add(Self.forever(sweep), forKey: "sweep")
    }
}

// MARK: - The edge hint's nudge

/// The motion of `EdgeHint`: a capsule that brightens as it moves
/// `distance` points left, and back, a second each way.
struct Nudge: UIViewRepresentable {
    var color: Color
    var distance: CGFloat

    func makeUIView(context: Context) -> NudgeView { NudgeView(color: UIColor(color)) }

    func updateUIView(_ view: NudgeView, context: Context) { view.distance = distance }
}

final class NudgeView: LoopView {
    private let bar = CALayer()

    var distance: CGFloat = 0 {
        didSet { if distance != oldValue { restartLoop() } }
    }

    init(color: UIColor) {
        super.init(frame: .zero)
        bar.backgroundColor = color.cgColor
        layer.addSublayer(bar)
    }

    override var loopLayers: [CALayer] { [bar] }

    override func startLoop() {
        bar.frame = bounds
        bar.cornerRadius = min(bounds.width, bounds.height) / 2
        let opacity = CABasicAnimation(keyPath: "opacity")
        opacity.fromValue = 0.35
        opacity.toValue = 0.8
        let shift = CABasicAnimation(keyPath: "transform.translation.x")
        shift.fromValue = 0
        shift.toValue = -distance
        let nudge = CAAnimationGroup()
        nudge.animations = [opacity, shift]
        nudge.duration = 1
        nudge.autoreverses = true
        nudge.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
        bar.add(Self.forever(nudge), forKey: "nudge")
    }
}
