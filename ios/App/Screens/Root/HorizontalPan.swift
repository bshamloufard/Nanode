import SwiftUI
import UIKit

/// A pan that only starts when the finger moves sideways, so vertical
/// scrolling underneath keeps working. Touches that start in a text field
/// never start it. The navigator decides per drag whether it applies.
struct HorizontalPan: UIGestureRecognizerRepresentable {
    /// Decide whether to compete for this touch (+1 right, -1 left).
    /// Another recognizer can still win, so only take ownership in onBegan.
    var shouldBegin: (_ direction: CGFloat) -> Bool
    var onBegan: () -> Void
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
        context.coordinator.shouldBegin = shouldBegin
    }

    func handleUIGestureRecognizerAction(_ recognizer: UIPanGestureRecognizer, context: Context) {
        let t = recognizer.translation(in: recognizer.view).x
        switch recognizer.state {
        case .began:
            context.coordinator.cancelVerticalScrolls()
            onBegan()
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
            // The way the finger has come so far, steadier than its speed
            // at this instant: more sideways than up or down starts it.
            let t = pan.translation(in: pan.view)
            let v = pan.velocity(in: pan.view)
            let dx = abs(t.x) > 1 ? t.x : v.x
            let dy = abs(t.x) > 1 ? t.y : v.y
            guard abs(dx) > abs(dy) else { return false }
            return shouldBegin(dx > 0 ? 1 : -1)
        }

        /// The vertical scroll views under the finger, and where each was
        /// when it landed. They may start scrolling alongside this pan;
        /// once it begins they are stopped and put back, so a sideways drag
        /// never also scrolls the timeline or the list.
        private var verticalScrolls: [(view: UIScrollView, offset: CGPoint)] = []

        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
            verticalScrolls.removeAll()
            var view = touch.view
            while let v = view {
                if v is UITextField || v is UITextView { return false }
                if let scroll = v as? UIScrollView, !Self.scrollsSideways(scroll) {
                    verticalScrolls.append((scroll, scroll.contentOffset))
                }
                view = v.superview
            }
            return true
        }

        func gestureRecognizer(
            _ recognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
        ) -> Bool {
            guard let scroll = other.view as? UIScrollView, other === scroll.panGestureRecognizer else { return false }
            return !Self.scrollsSideways(scroll)
        }

        func cancelVerticalScrolls() {
            for (scroll, offset) in verticalScrolls {
                scroll.panGestureRecognizer.isEnabled = false
                scroll.panGestureRecognizer.isEnabled = true
                scroll.setContentOffset(offset, animated: false)
            }
            verticalScrolls.removeAll()
        }

        private static func scrollsSideways(_ scroll: UIScrollView) -> Bool {
            scroll.contentSize.width > scroll.bounds.width + 1
        }

        func gestureRecognizer(
            _ recognizer: UIGestureRecognizer,
            shouldBeRequiredToFailBy other: UIGestureRecognizer
        ) -> Bool {
            false
        }
    }
}
