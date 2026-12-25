import SwiftUI
import UIKit

/// Pulls a row up or down, or a sheet off its page. Sideways is the way
/// back to the thread, and a finger that goes that way first is not this
/// one's.
struct VerticalPan: UIGestureRecognizerRepresentable {
    /// Only down, and only once what scrolls under the finger is at its top.
    var leaves = false
    /// Off, it also lets go of a finger that is down, for good.
    var isOn = true
    var changed: (_ distance: CGFloat) -> Void
    /// The distance, and the finger's speed in points a second, as it lifts.
    var ended: (_ distance: CGFloat, _ speed: CGFloat) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator(leaves: leaves) }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let pan = UIPanGestureRecognizer()
        pan.maximumNumberOfTouches = 1
        pan.delegate = context.coordinator
        return pan
    }

    func updateUIGestureRecognizer(_ pan: UIPanGestureRecognizer, context: Context) {
        pan.isEnabled = isOn
    }

    func handleUIGestureRecognizerAction(_ pan: UIPanGestureRecognizer, context: Context) {
        // Measured on the window: the row itself moves with the finger.
        let distance = pan.translation(in: pan.view?.window).y
        switch pan.state {
        case .began, .changed: changed(distance)
        case .ended: ended(distance, pan.velocity(in: pan.view?.window).y)
        case .cancelled, .failed: ended(0, 0)
        default: break
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        private let leaves: Bool
        /// What scrolls under the finger.
        private var scrolls: [UIScrollView] = []

        init(leaves: Bool) { self.leaves = leaves }

        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
            scrolls =
                leaves ? sequence(first: touch.view, next: { $0?.superview }).compactMap { $0 as? UIScrollView } : []
            return true
        }

        /// It goes first: a page at its top is not scrolled further.
        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldBeRequiredToFailBy other: UIGestureRecognizer)
            -> Bool
        {
            leaves && scrolls.contains { $0.panGestureRecognizer === other }
        }

        func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            guard let pan = recognizer as? UIPanGestureRecognizer else { return false }
            let speed = pan.velocity(in: pan.view)
            guard abs(speed.y) > abs(speed.x) else { return false }
            guard leaves else { return true }
            // Where a pull asks for news, it is not the way out.
            return speed.y > 0
                && scrolls.allSatisfy {
                    $0.refreshControl == nil && $0.contentOffset.y <= 1 - $0.adjustedContentInset.top
                }
        }
    }
}
