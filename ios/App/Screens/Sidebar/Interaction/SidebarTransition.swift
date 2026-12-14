import Metal
import UIKit

/// Installs a full-width horizontal gesture over two sibling views.
/// The client supplies the vertical scrollers and positions the list and toolbars.
final class SidebarTransition: NSObject, UIGestureRecognizerDelegate {
    var canOpen: () -> Bool = { true }
    var visibilityChanged: ((Bool) -> Void)?

    private let host: UIView
    private let thread: UIView
    private let menu: UIView
    private let backdrop = BackdropView(device: MTLCreateSystemDefaultDevice())
    private let pan = UIPanGestureRecognizer()
    private var motion = SidebarMotion()
    private var displayLink: CADisplayLink?
    private var previousTime: CFTimeInterval = 0
    private var lastSize: CGSize = .zero
    private let apply: (_ offset: CGFloat, _ listOpacity: CGFloat, _ toolsOpacity: CGFloat) -> Void

    init(host: UIView, thread: UIView, menu: UIView, scrollers: [UIScrollView],
         apply: @escaping (CGFloat, CGFloat, CGFloat) -> Void) {
        self.host = host
        self.thread = thread
        self.menu = menu
        self.apply = apply
        super.init()
        if let backdrop {
            host.insertSubview(backdrop, aboveSubview: thread)
        }
        pan.maximumNumberOfTouches = 1
        pan.delegate = self
        pan.addTarget(self, action: #selector(dragged))
        host.addGestureRecognizer(pan)
        for scroll in scrollers {
            scroll.panGestureRecognizer.require(toFail: pan)
        }
        menu.isHidden = true
    }

    func layout() {
        if lastSize != host.bounds.size {
            lastSize = host.bounds.size
            backdrop?.frame = host.bounds
            invalidate()
            render()
        }
    }

    func invalidate() { backdrop?.invalidate() }

    func setOpen(_ open: Bool, animated: Bool = true) {
        guard !open || canOpen() else { return }
        host.endEditing(true)
        motion.settle(open: open, animated: animated && !UIAccessibility.isReduceMotionEnabled)
        render()
        // A selection, a keyboard dismissal or a stream may have changed
        // the thread. Capture it on the next tick, after SwiftUI lays it out.
        if !open { invalidate() }
    }

    func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        var view = touch.view
        while let v = view, v !== host {
            if v is UITextField || v is UITextView { return false }
            if let scroll = v as? UIScrollView, scroll.contentSize.width > scroll.bounds.width + 1 {
                return false
            }
            view = v.superview
        }
        return true
    }

    // SwiftUI creates the timeline scroller dynamically and replaces it
    // when a new thread opens. Give this pan the same priority there.
    func gestureRecognizer(_ recognizer: UIGestureRecognizer,
                           shouldBeRequiredToFailBy other: UIGestureRecognizer) -> Bool {
        guard let scroll = other.view as? UIScrollView, scroll.isDescendant(of: thread) else { return false }
        return other === scroll.panGestureRecognizer && scroll.contentSize.width <= scroll.bounds.width + 1
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        let v = pan.velocity(in: host)
        guard abs(v.x) > abs(v.y) else { return false }
        return !menu.isHidden || (v.x > 0 && canOpen())
    }

    @objc private func dragged() {
        let width = host.bounds.width
        switch pan.state {
        case .began:
            host.endEditing(true)
            if motion.isOpen { invalidate() }
            motion.begin()
            fallthrough
        case .changed:
            motion.drag(translation: pan.translation(in: host).x, width: width)
        case .ended, .cancelled, .failed:
            motion.end(velocityX: pan.velocity(in: host).x, width: width, cancelled: pan.state != .ended)
            if UIAccessibility.isReduceMotionEnabled {
                motion.settle(open: motion.target == 1, animated: false)
            }
        default:
            return
        }
        render()
    }

    private func render() {
        let p = motion.progress
        let reduced = UIAccessibility.isReduceMotionEnabled
        let hidden = p == 0 && motion.listOpacity == 0 && motion.target == 0 && !motion.isDragging
        if menu.isHidden != hidden {
            menu.isHidden = hidden
            visibilityChanged?(!hidden)
            // Release the snapshot at rest. Scrolling or streaming can
            // change the next opening even when the thread ID is the same.
            if hidden { invalidate() }
        }
        menu.isUserInteractionEnabled = motion.isOpen
        thread.isUserInteractionEnabled = hidden
        thread.accessibilityElementsHidden = !hidden
        if let backdrop {
            backdrop.draw(thread: thread, progress: reduced && p > 0 ? 1 : p)
        } else {
            thread.alpha = 1 - p * 0.94
        }
        apply(reduced ? 0 : motion.horizontalOffset(width: host.bounds.width),
              motion.listOpacity, motion.toolsOpacity)

        if motion.needsFrames && displayLink == nil {
            let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
            let maximum = Float(host.window?.windowScene?.screen.maximumFramesPerSecond ?? 60)
            link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: maximum, preferred: maximum)
            previousTime = CACurrentMediaTime()
            link.add(to: .main, forMode: .common)
            displayLink = link
        } else if !motion.needsFrames {
            displayLink?.invalidate()
            displayLink = nil
        }
    }

    @objc private func tick(_ link: CADisplayLink) {
        let now = link.targetTimestamp
        motion.advance(by: max(0, now - previousTime))
        previousTime = now
        render()
    }
}
