import SwiftUI

/// How much a process wrote lately: five bars, the newest on the right,
/// each as tall as that sample was busy. All of them at rest means it is
/// quiet, which is a fact too. Grey: a process is not the agent's turn.
///
/// It moves only when a sample arrives, so what looks alive is alive, and
/// stands still under Reduce Motion, where the words beside it say it.
struct ActivityTrace: View {
    static let bars = 5
    static let height: CGFloat = 12

    /// Oldest first, each 0...1. Fewer than five are padded on the left.
    let samples: [Double]
    /// The machine is paused: the bars are at rest and dimmer.
    var frozen = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var shown: [Double] {
        let tail = samples.suffix(Self.bars).map { min(1, max(0, $0)) }
        return Array(repeating: 0, count: Self.bars - tail.count) + tail
    }

    var body: some View {
        HStack(alignment: .bottom, spacing: 2) {
            ForEach(Array(shown.enumerated()), id: \.offset) { _, value in
                let level = frozen ? 0 : value
                Capsule()
                    .fill(level > 0 ? Palette.textStrong : Palette.textFaint)
                    .frame(width: 2, height: 2 + (Self.height - 2) * level)
            }
        }
        .frame(height: Self.height, alignment: .bottom)
        .animation(reduceMotion ? nil : Motion.disclose, value: shown)
        .accessibilityHidden(true)
    }
}
