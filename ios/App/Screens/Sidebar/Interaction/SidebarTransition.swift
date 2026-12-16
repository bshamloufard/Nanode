import UIKit

/// Installs a full-width horizontal gesture over two sibling views.
/// The client supplies the vertical scrollers and positions the list and toolbars.
final class SidebarTransition: NSObject, UIGestureRecognizerDelegate {
    var canOpen: () -> Bool = { true }
    var visibilityChanged: ((Bool) -> Void)?

    /// How much the thread shrinks behind the open list.
    private static let recede: CGFloat = 0.05

    private let host: UIView
    private let thread: UIView
    private let menu: UIView
    private let backdrop = BackdropView()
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
        host.insertSubview(backdrop, aboveSubview: thread)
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
            backdrop.frame = host.bounds
            render()
        }
    }

    func setOpen(_ open: Bool, animated: Bool = true) {
        guard !open || canOpen() else { return }
        host.endEditing(true)
        motion.settle(open: open, animated: animated && !UIAccessibility.isReduceMotionEnabled)
        render()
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
        }
        menu.isUserInteractionEnabled = motion.isOpen
        thread.isUserInteractionEnabled = hidden
        thread.accessibilityElementsHidden = !hidden
        backdrop.progress = reduced && p > 0 ? 1 : p
        // The thread recedes about its centre. A transform on the view itself
        // would move it off the screen's edges, and SwiftUI would lay it out
        // again for the safe area it lost.
        let scale = 1 - Self.recede * (reduced ? 0 : p)
        thread.layer.sublayerTransform = CATransform3DMakeScale(scale, scale, 1)
        apply(reduced ? 0 : motion.horizontalOffset(width: host.bounds.width),
              motion.listOpacity, motion.toolsOpacity)

        if motion.needsFrames && displayLink == nil {
            let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
            link.preferredFrameRateRange = .full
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
        // The thread that was picked is built in the first frame, which
        // takes as long as many. The list leaves after it, not during it.
        motion.advance(by: min(max(0, now - previousTime), 1 / 30))
        previousTime = now
        render()
    }
}
