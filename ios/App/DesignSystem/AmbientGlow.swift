import SwiftUI

/// The glow behind the content: three soft blobs in the state's two hues,
/// drifting on 19, 23 and 15 second loops so they never sync up. A change of
/// tone fades the hues over 1.4 s. With Reduce Motion the blobs hold still.
///
/// It sits under the content, never on top of it, and ignores touches.
struct AmbientGlow: View {
    var tone: Tone
    var intensity: Double = 1
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let (a, b) = tone.glowColors
        GeometryReader { geo in
            let h = geo.size.height
            let w = geo.size.width
            ZStack(alignment: .topLeading) {
                blob(color: a, width: 300, height: 260, blur: 70, opacity: 0.42, drift: .one)
                    .position(x: -60 + 150, y: h - 40 - 130)
                blob(color: b, width: 320, height: 280, blur: 80, opacity: 0.34, drift: .two)
                    .position(x: w + 80 - 160, y: h + 40 - 140)
                blob(color: a, width: 240, height: 220, blur: 60, opacity: 0.30, drift: .three)
                    .position(x: 90 + 120, y: h + 120 - 110)
            }
        }
        .opacity(intensity)
        .animation(Motion.hueFade, value: tone)
        .animation(.easeInOut(duration: 1.2), value: intensity)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
        .ignoresSafeArea()
    }

    private func blob(color: Color, width: CGFloat, height: CGFloat, blur: CGFloat, opacity: Double, drift: Drift) -> some View {
        Ellipse()
            .fill(color)
            .frame(width: width, height: height)
            .blur(radius: blur)
            .opacity(opacity)
            .modifier(DriftModifier(drift: drift, enabled: !reduceMotion))
    }
}

private enum Drift { case one, two, three }

private struct DriftFrame {
    var x: CGFloat = 0
    var y: CGFloat = 0
    var scale: CGFloat = 1
}

/// The prototype's tern-d1/d2/d3 keyframes, as three segments each.
private struct DriftPath {
    var x: [CGFloat]
    var y: [CGFloat]
    var scale: [CGFloat]
    var durations: [Double]

    static func of(_ drift: Drift) -> DriftPath {
        switch drift {
        case .one:
            // 19 s: (0,0)·1 → 33% (60,-40)·1.15 → 66% (-40,20)·.9 → (0,0)·1
            DriftPath(x: [60, -40, 0], y: [-40, 20, 0], scale: [1.15, 0.9, 1], durations: [6.27, 6.27, 6.46])
        case .two:
            // 23 s: (0,0)·1 → 50% (-70,-30)·1.2 → back
            DriftPath(x: [-70, -35, 0], y: [-30, -15, 0], scale: [1.2, 1.1, 1], durations: [11.5, 5.75, 5.75])
        case .three:
            // 15 s: (0,0) → 40% (40,30) → 80% (-30,-20) → back
            DriftPath(x: [40, -30, 0], y: [30, -20, 0], scale: [1, 1, 1], durations: [6, 6, 3])
        }
    }
}

private struct DriftModifier: ViewModifier {
    let drift: Drift
    let enabled: Bool

    func body(content: Content) -> some View {
        if enabled {
            let p = DriftPath.of(drift)
            content.keyframeAnimator(initialValue: DriftFrame(), repeating: true) { view, f in
                view.offset(x: f.x, y: f.y).scaleEffect(f.scale)
            } keyframes: { _ in
                KeyframeTrack(\.x) {
                    CubicKeyframe(p.x[0], duration: p.durations[0])
                    CubicKeyframe(p.x[1], duration: p.durations[1])
                    CubicKeyframe(p.x[2], duration: p.durations[2])
                }
                KeyframeTrack(\.y) {
                    CubicKeyframe(p.y[0], duration: p.durations[0])
                    CubicKeyframe(p.y[1], duration: p.durations[1])
                    CubicKeyframe(p.y[2], duration: p.durations[2])
                }
                KeyframeTrack(\.scale) {
                    CubicKeyframe(p.scale[0], duration: p.durations[0])
                    CubicKeyframe(p.scale[1], duration: p.durations[1])
                    CubicKeyframe(p.scale[2], duration: p.durations[2])
                }
            }
        } else {
            content
        }
    }
}
