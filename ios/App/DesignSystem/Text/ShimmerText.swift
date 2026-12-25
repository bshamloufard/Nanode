import SwiftUI

/// "Thinking": a highlight sweeps across dim text.
///
/// The app's one gradient, and a mask: a band of the text grey, clear at
/// both ends along an eased ramp, seen only through the letters. It moves
/// no hue.
struct ShimmerText: View {
    let text: String
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        // The words change at once. Faded, the new word would show where
        // the row is going while the old one is still on its way there.
        let label = Text(text).type(.rowTitle).contentTransition(.identity)
        if reduceMotion {
            label.foregroundStyle(Palette.textSecondary)
        } else {
            label
                .foregroundStyle(Palette.textFaint)
                // Core Animation sweeps the band (Loops.swift).
                .overlay { ShimmerBand(stops: Self.band).mask(label) }
        }
    }

    /// Clear, up to the text grey at the middle, and back, along a
    /// smoothstep: the band has no edge to see.
    private static let band: [Gradient.Stop] = {
        let samples = 12
        return (0...samples).map { i in
            let t = CGFloat(i) / CGFloat(samples)
            let rise = 1 - abs(2 * t - 1)
            return Gradient.Stop(color: Palette.text.opacity(rise.smooth(0, 1)), location: t)
        }
    }()
}
