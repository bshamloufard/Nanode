import SwiftUI
import UIKit

/// Pulls a row up or down. Sideways is the way back to the thread, and a
/// finger that goes that way first is not this one's.
struct RowPan: UIGestureRecognizerRepresentable {
    var changed: (_ distance: CGFloat) -> Void
    /// The distance, and the finger's speed in points a second, as it lifts.
    var ended: (_ distance: CGFloat, _ speed: CGFloat) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let pan = UIPanGestureRecognizer()
        pan.maximumNumberOfTouches = 1
        pan.delegate = context.coordinator
        return pan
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
        func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            guard let pan = recognizer as? UIPanGestureRecognizer else { return false }
            let speed = pan.velocity(in: pan.view)
            return abs(speed.y) > abs(speed.x)
        }
    }
}
