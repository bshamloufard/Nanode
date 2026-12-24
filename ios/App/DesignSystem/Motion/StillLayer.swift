import QuartzCore

extension CALayer {
    /// A layer that is set anew with each frame. Core Animation would ease
    /// it from one to the next, and it would always be late.
    func stopImplicitAnimations() {
        actions = Dictionary(uniqueKeysWithValues: Self.setByHand.map { ($0, NSNull()) })
    }

    private static let setByHand = ["contents", "backgroundColor", "bounds", "position", "opacity"]
}
