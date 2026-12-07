import SwiftUI

/// A state dot: the smallest mark, and where most of the app's colour
/// lives. Pulsing (the prototype's tern-pulse: opacity 1 → .35, scale
/// 1 → .8) means something is happening right now.
struct StatusDot: View {
    /// Beside small text: a header's status line.
    static let small: CGFloat = 6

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

/// A dot in the user's colour with a ring that expands and fades (the
/// prototype's tern-ring): the user is being asked for something.
struct RingingDot: View {
    var color: Color = Tone.user.color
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
///
/// The second of the app's two gradients, and like the edge fade it is a
/// mask: a band of the text grey, clear at both ends along an eased ramp,
/// seen only through the letters. It moves no hue.
struct ShimmerText: View {
    let text: String
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let label = Text(text).type(.rowTitle)
        if reduceMotion {
            label.foregroundStyle(Palette.textSecondary)
        } else {
            label
                .foregroundStyle(Palette.textFaint)
                .overlay {
                    GeometryReader { geo in
                        let w = geo.size.width
                        LinearGradient(stops: Self.band, startPoint: .leading, endPoint: .trailing)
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

    /// Clear, up to the text grey at the middle, and back, along a
    /// smoothstep: the band has no edge to see.
    private static let band: [Gradient.Stop] = {
        let samples = 12
        return (0...samples).map { i in
            let t = Double(i) / Double(samples)
            let rise = 1 - abs(2 * t - 1)
            return Gradient.Stop(color: Palette.text.opacity(rise * rise * (3 - 2 * rise)), location: t)
        }
    }()
}

/// A blinking block caret (the prototype's tern-caret).
struct BlinkingCaret: View {
    var color: Color = Palette.textStrong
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

/// A spinner in the app's colours, at one of three sizes.
struct Spinner: View {
    enum Size {
        /// Beside a value in a row.
        case mini
        /// Beside a line of text.
        case small
        /// By itself, in an empty state.
        case regular
    }

    var size: Size = .small
    var tint: Color = Palette.textSecondary

    init(_ size: Size = .small, tint: Color = Palette.textSecondary) {
        self.size = size
        self.tint = tint
    }

    var body: some View {
        ProgressView()
            .controlSize(controlSize)
            .tint(tint)
    }

    private var controlSize: ControlSize {
        switch size {
        case .mini: .mini
        case .small: .small
        case .regular: .regular
        }
    }
}

/// A state, said: a mark in the tone's colour, then a few words in grey
/// ("Needs your decision", "Approved", "Done"). The line over a sheet's or
/// a card's title, and a turn's last word.
///
/// The colour is the mark's alone. The words never take it: a sentence in
/// a hue is harder to read and says nothing the mark has not said.
struct StatusLabel: View {
    enum Mark {
        /// Asking for the user: a dot with an expanding ring.
        case ringing
        case dot
        case symbol(String)
    }

    let text: String
    let tone: Tone
    var mark: Mark = .dot
    /// A quieter second half ("1m 58s · $0.34").
    var detail: String?

    init(_ text: String, tone: Tone, mark: Mark = .dot, detail: String? = nil) {
        self.text = text
        self.tone = tone
        self.mark = mark
        self.detail = detail
    }

    var body: some View {
        HStack(spacing: Spacing.s) {
            switch mark {
            case .ringing: RingingDot(color: tone.color)
            case .dot: StatusDot(color: tone.color)
            case .symbol(let name):
                Image(systemName: name)
                    .icon(.small)
                    .foregroundStyle(tone.color)
                    .accessibilityHidden(true)
            }
            Text(text)
                .type(.label, weight: .semibold)
                // Nothing happening is said more quietly.
                .foregroundStyle(tone == .idle ? Palette.textSecondary : Palette.text)
            if let detail {
                Text(detail)
                    .type(.label, weight: .regular)
                    .foregroundStyle(Palette.textTertiary)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

extension View {
    /// Marks a line as a warning (`.user`) or an error (`.failed`): the
    /// tone's glyph goes before it, in the tone's colour, and the words
    /// keep their own grey. Nil marks nothing.
    func flagged(_ tone: Tone?) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.xs + Spacing.xxs) {
            if let tone {
                Image(systemName: tone.flagSymbol)
                    .imageScale(.small)
                    .foregroundStyle(tone.color)
                    .accessibilityLabel(tone == .failed ? "Error" : "Warning")
            }
            self
        }
    }
}

private extension Tone {
    var flagSymbol: String {
        switch self {
        case .failed: "exclamationmark.circle.fill"
        case .done: "checkmark.circle.fill"
        case .agent, .user, .idle: "exclamationmark.triangle.fill"
        }
    }
}

/// A thin bar filled to a fraction (the month's budget).
struct Meter: View {
    let fraction: Double
    var color: Color = Palette.textSecondary

    var body: some View {
        GeometryReader { geo in
            Capsule()
                .fill(color)
                .frame(width: geo.size.width * min(1, max(0, fraction)))
        }
        .frame(height: 3)
        .background(Palette.fill, in: .capsule)
        .accessibilityHidden(true)
    }
}
