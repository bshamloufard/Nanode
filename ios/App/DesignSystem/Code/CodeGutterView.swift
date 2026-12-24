import SwiftUI
import UIKit

/// The line numbers, right-aligned, at the left edge of what is on screen.
final class CodeGutterView: UIView {
    var lines: [(number: Int, top: CGFloat)] = [] { didSet { setNeedsDisplay() } }
    var metrics: CodeMetrics?

    override init(frame: CGRect) {
        super.init(frame: frame)
        contentMode = .redraw
        isAccessibilityElement = false
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ rect: CGRect) {
        guard let metrics else { return }
        let attributes = metrics.numberAttributes
        for (number, top) in lines where top < bounds.height && top > -metrics.lineHeight {
            let text = "\(number)" as NSString
            let size = text.size(withAttributes: attributes)
            text.draw(at: CGPoint(x: metrics.numberX(width: size.width, in: bounds.width), y: top + metrics.baselineLift), withAttributes: attributes)
        }
    }
}
