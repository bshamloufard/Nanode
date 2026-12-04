import SwiftUI
import UIKit
import WebKit

/// A pan that only starts when the finger moves sideways, so vertical
/// scrolling underneath keeps working. Touches that start in a text field
/// never start it. The navigator decides per drag whether it applies.
struct HorizontalPan: UIGestureRecognizerRepresentable {
    var isEnabled: Bool
    /// Asked when a sideways drag starts, with the sign of its direction
    /// (+1 right, -1 left). Return false to let the touch go elsewhere.
    var shouldBegin: (_ direction: CGFloat) -> Bool
    var onChanged: (_ translation: CGFloat) -> Void
    /// Translation and velocity (points per second) when the finger lifts.
    var onEnded: (_ translation: CGFloat, _ velocity: CGFloat) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator {
        Coordinator()
    }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let pan = UIPanGestureRecognizer()
        pan.maximumNumberOfTouches = 1
        pan.delegate = context.coordinator
        context.coordinator.shouldBegin = shouldBegin
        return pan
    }

    func updateUIGestureRecognizer(_ recognizer: UIPanGestureRecognizer, context: Context) {
        recognizer.isEnabled = isEnabled
        context.coordinator.shouldBegin = shouldBegin
    }

    func handleUIGestureRecognizerAction(_ recognizer: UIPanGestureRecognizer, context: Context) {
        let t = recognizer.translation(in: recognizer.view).x
        switch recognizer.state {
        case .began:
            context.coordinator.cancelVerticalScrolls()
        case .changed:
            onChanged(t)
        case .ended, .cancelled, .failed:
            onEnded(t, recognizer.velocity(in: recognizer.view).x)
        default:
            break
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var shouldBegin: (CGFloat) -> Bool = { _ in false }

        func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            guard let pan = recognizer as? UIPanGestureRecognizer else { return false }
            let v = pan.velocity(in: pan.view)
            let t = pan.translation(in: pan.view)
            let dx = abs(v.x) > 1 ? v.x : t.x
            let dy = abs(v.y) > 1 ? v.y : t.y
            guard abs(dx) > abs(dy) * 1.2 else { return false }
            return shouldBegin(dx > 0 ? 1 : -1)
        }

        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
            var view = touch.view
            while let v = view {
                if v is UITextField || v is UITextView { return false }
                // The live view while the user drives it: drags are the
                // desktop's mouse, not navigation.
                if v is WKWebView { return false }
                view = v.superview
            }
            return true
        }

        /// Pans of vertical scroll views under the finger. They may start
        /// alongside this pan; once it begins they are cancelled, so a
        /// sideways drag never also scrolls the timeline.
        private var verticalScrollPans: [UIGestureRecognizer] = []

        func gestureRecognizer(
            _ recognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
        ) -> Bool {
            guard let scroll = other.view as? UIScrollView, other === scroll.panGestureRecognizer else { return false }
            let scrollsSideways = scroll.contentSize.width > scroll.bounds.width + 1
            if !scrollsSideways { verticalScrollPans.append(other) }
            return !scrollsSideways
        }

        func cancelVerticalScrolls() {
            for pan in verticalScrollPans where pan.state == .began || pan.state == .changed {
                pan.isEnabled = false
                pan.isEnabled = true
            }
            verticalScrollPans.removeAll()
        }

        func gestureRecognizer(
            _ recognizer: UIGestureRecognizer,
            shouldBeRequiredToFailBy other: UIGestureRecognizer
        ) -> Bool {
            false
        }
    }
}
