import SwiftUI
import UIKit

/// The blur the thread list opens over. The main panel goes out of focus
/// where it is, steadily with the finger, and always most at the left edge,
/// under the list's titles: the right edge is an eighth as soft, so the
/// thread stays there as shapes and glow, however far the list is out.
/// Closing, it comes back into focus the same way.
///
/// It is Core Animation's variable blur on a backdrop, so the panel under
/// it never redraws for it, and nothing is tinted: black stays black and
/// bright parts spread into glow. That filter is not public API
/// (`CAFilter`); where it is missing, the system blur fades in instead.
struct SidebarBlur: UIViewRepresentable {
    let amount: CGFloat

    func makeUIView(context: Context) -> SidebarBlurView { SidebarBlurView() }
    func updateUIView(_ view: SidebarBlurView, context: Context) { view.amount = amount }
}

final class SidebarBlurView: UIVisualEffectView {
    /// How soft the panel's left edge is under the open list: past reading.
    private static let radius: CGFloat = 20
    /// How many times the softness halves from the left edge to the right.
    private static let halvings: CGFloat = 3

    private let filter = SidebarBlurView.makeFilter()
    private var backdrop: CALayer? { subviews.first?.layer }

    var amount: CGFloat = 0 {
        didSet { if amount != oldValue { apply() } }
    }

    init() {
        super.init(effect: UIBlurEffect(style: .regular))
        isUserInteractionEnabled = false
        if let filter {
            filter.setValue(true, forKey: "inputNormalizeEdges")
            filter.setValue(Self.slope, forKey: "inputMaskImage")
            backdrop?.filters = [filter]
            // The system blur's tint and grain: the panel keeps its own colours.
            for view in subviews.dropFirst() { view.alpha = 0 }
        }
        apply()
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        // Full resolution: the right edge, the least blurred, keeps its detail.
        if let window { backdrop?.setValue(window.traitCollection.displayScale, forKey: "scale") }
    }

    private func apply() {
        isHidden = amount <= 0
        guard filter != nil else {
            alpha = amount
            return
        }
        // The layer keeps its own copy of the filter: change that one.
        backdrop?.setValue(Self.radius * amount, forKeyPath: "filters.variableBlur.inputRadius")
    }

    private static func makeFilter() -> NSObject? {
        let make = NSSelectorFromString("filterWithType:")
        guard let type = NSClassFromString("CAFilter") as? NSObject.Type, type.responds(to: make) else { return nil }
        return type.perform(make, with: "variableBlur")?.takeUnretainedValue() as? NSObject
    }

    /// The radius across the width, as opacity (opaque is the full radius).
    private static let slope: CGImage? = {
        let width = 64
        let pixels = (0..<width).flatMap { i -> [UInt8] in
            let x = CGFloat(i) / CGFloat(width - 1)
            return [0, 0, 0, UInt8(pow(2, -halvings * x) * 255)]
        }
        guard let data = CGDataProvider(data: Data(pixels) as CFData) else { return nil }
        return CGImage(
            width: width, height: 1, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: data, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }()
}
