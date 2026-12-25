import SwiftUI
import UIKit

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
            if isVariable {
                backdrop?.setValue(radius, forKeyPath: "filters.variableBlur.inputRadius")
            } else {
                alpha = min(1, radius / 14)
            }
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
