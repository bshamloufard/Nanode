import SwiftUI

extension View {
    /// A floating pill: glass with round ends, `height` tall, over a fill
    /// where it needs one to be seen.
    func glassCapsule(height: CGFloat, fill: Color = .clear, interactive: Bool = false) -> some View {
        frame(height: height)
            .background(fill, in: .capsule)
            .navGlass(in: .capsule, interactive: interactive)
    }

    /// A floating round button.
    func glassCircle(_ size: CGFloat, fill: Color = .clear) -> some View {
        frame(width: size, height: size)
            .background(fill, in: .circle)
            .navGlass(in: .circle, interactive: true)
    }
}
