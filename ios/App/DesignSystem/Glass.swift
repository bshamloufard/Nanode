import SwiftUI

/// Liquid Glass belongs to the navigation layer only (header buttons, the
/// status pill, the composer, sheets, the toast), never to content. These
/// helpers wrap the system's `glassEffect` so every glass surface in the app
/// is made the same way.
extension View {
    /// A glass capsule or rounded surface on the navigation layer.
    func navGlass<S: Shape>(in shape: S, interactive: Bool = false, tint: Color? = nil) -> some View {
        var glass = Glass.regular
        if let tint { glass = glass.tint(tint) }
        if interactive { glass = glass.interactive() }
        return glassEffect(glass, in: shape)
    }

    /// A hairline ring outside a glass surface (the pill's state ring).
    func stateRing<S: InsettableShape>(_ shape: S, color: Color) -> some View {
        overlay { shape.strokeBorder(color, lineWidth: 1) }
    }
}

/// A soft gradient under the floating header so scrolled content fades out
/// instead of colliding with the glass buttons.
struct TopFade: View {
    var height: CGFloat = 120
    var color: Color = Palette.background
    /// How far down the fade stays opaque, as a fraction of its height.
    var solid: CGFloat = 0.45

    var body: some View {
        LinearGradient(
            stops: [
                .init(color: color, location: 0),
                .init(color: color, location: solid),
                .init(color: color.opacity(0), location: 1),
            ],
            startPoint: .top, endPoint: .bottom
        )
        .frame(height: height)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}
