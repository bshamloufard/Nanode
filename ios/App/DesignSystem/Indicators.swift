import SwiftUI

/// A state dot. Pulsing (the prototype's tern-pulse: opacity 1 → .35, scale
/// 1 → .8) means something is happening right now.
struct StatusDot: View {
    var color: Color
    var size: CGFloat = 8
    var pulsing = false
    var period: Double = 1.4
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        if pulsing && !reduceMotion {
            Circle()
                .fill(color)
                .frame(width: size, height: size)
                .phaseAnimator([false, true]) { dot, dim in
                    dot.opacity(dim ? 0.35 : 1).scaleEffect(dim ? 0.8 : 1)
                } animation: { _ in
                    .easeInOut(duration: period / 2)
                }
                .accessibilityHidden(true)
        } else {
            Circle()
                .fill(color)
                .frame(width: size, height: size)
                .accessibilityHidden(true)
        }
    }
}

/// An amber dot with a ring that expands and fades (the prototype's
/// tern-ring): the user is being asked for something.
struct RingingDot: View {
    var color: Color = Palette.amber
    var size: CGFloat = 8
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: size, height: size)
            .background {
                if !reduceMotion {
                    Circle()
                        .fill(color)
                        .keyframeAnimator(initialValue: RingFrame(), repeating: true) { ring, frame in
                            ring.scaleEffect(frame.scale).opacity(frame.opacity)
                        } keyframes: { _ in
                            KeyframeTrack(\.scale) {
                                LinearKeyframe(1, duration: 0)
                                CubicKeyframe(1 + 28 / size, duration: 1.6)
                            }
                            KeyframeTrack(\.opacity) {
                                LinearKeyframe(0.55, duration: 0)
                                CubicKeyframe(0, duration: 1.6)
                            }
                        }
                }
            }
            .accessibilityHidden(true)
    }

    private struct RingFrame {
        var scale: CGFloat = 1
        var opacity: Double = 0.55
    }
}

/// "Thinking": a highlight sweeps across dim text.
struct ShimmerText: View {
    let text: String
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let label = Text(text).type(.rowTitle)
        if reduceMotion {
            label.foregroundStyle(Palette.text(0.5))
        } else {
            label
                .foregroundStyle(Palette.text(0.35))
                .overlay {
                    GeometryReader { geo in
                        let w = geo.size.width
                        LinearGradient(
                            stops: [
                                .init(color: Palette.text(0), location: 0),
                                .init(color: Palette.text, location: 0.5),
                                .init(color: Palette.text(0), location: 1),
                            ],
                            startPoint: .leading, endPoint: .trailing
                        )
                        .frame(width: w * 0.6)
                        .keyframeAnimator(initialValue: -w * 0.6, repeating: true) { band, x in
                            band.offset(x: x)
                        } keyframes: { _ in
                            KeyframeTrack {
                                LinearKeyframe(-w * 0.6, duration: 0)
                                LinearKeyframe(w * 1.2, duration: 1.6)
                            }
                        }
                    }
                    .mask(label)
                }
        }
    }
}

/// A blinking block caret (the prototype's tern-caret).
struct BlinkingCaret: View {
    var color: Color = Palette.text(0.7)
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Rectangle()
            .fill(color)
            .frame(width: 7, height: 13)
            .phaseAnimator([true, false]) { caret, on in
                caret.opacity(on || reduceMotion ? 1 : 0)
            } animation: { _ in
                .linear(duration: 0.01).delay(0.5)
            }
            .accessibilityHidden(true)
    }
}

/// The edge hint: a small bar at the right edge saying "there is more this way".
struct EdgeHint: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Capsule()
            .fill(Palette.text)
            .frame(width: 4, height: 44)
            .phaseAnimator([false, true]) { bar, out in
                bar.offset(x: out && !reduceMotion ? -5 : 0).opacity(out ? 0.8 : 0.35)
            } animation: { _ in
                .easeInOut(duration: 1)
            }
            .accessibilityHidden(true)
    }
}
