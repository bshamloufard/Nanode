import UIKit

/// One of the two places beside the thread: its threads on the left, its
/// machine on the right.
final class SidePlace {
    let view: UIView
    /// Which way a finger goes to open it: 1 to the right, -1 to the left.
    fileprivate let way: CGFloat
    /// What it scrolls: the swipe comes before that.
    fileprivate let scrolls: UIView
    fileprivate var motion = SidebarMotion()
    /// Puts what is on it where the motion has it.
    fileprivate let apply: (Pose) -> Void

    var canOpen: () -> Bool = { true }
    /// Whether a swipe may take the user away from it.
    var canLeave: () -> Bool = { true }
    /// It came on screen, or has gone.
    var visibilityChanged: ((Bool) -> Void)?
    /// It has arrived, and is in the user's hands.
    var arrived: (() -> Void)?

    struct Pose: Equatable {
        /// 0 is the thread, 1 this place at rest over it.
        var progress: CGFloat = 0
        /// How far its words are from their place.
        var offset: CGFloat = 0
        var words: CGFloat = 0
        var tools: CGFloat = 0
    }

    init(_ view: UIView, opensToThe way: UIRectEdge, scrolls: UIView, apply: @escaping (Pose) -> Void) {
        self.view = view
        self.way = way == .right ? 1 : -1
        self.scrolls = scrolls
        self.apply = apply
        view.isHidden = true
    }

    fileprivate var isAway: Bool {
        motion.progress == 0 && motion.listOpacity == 0 && motion.target == 0 && !motion.isDragging
    }
}

/// Goes from the thread to a place beside it and back, under one finger or
/// by a button. A gesture goes one stop: from one place to the other, the
/// thread is between.
final class SidebarTransition: NSObject, UIGestureRecognizerDelegate {
    /// How much the thread shrinks behind an open place.
    private static let recede: CGFloat = 0.05

    private let host: UIView
    private let thread: UIView
    private let places: [SidePlace]
    private let pan = UIPanGestureRecognizer()
    /// The place that is open, or on its way.
    private var place: SidePlace?
    private var displayLink: CADisplayLink?
    private var previousTime: CFTimeInterval = 0
    private var lastSize: CGSize = .zero

    init(host: UIView, thread: UIView, places: [SidePlace]) {
        self.host = host
        self.thread = thread
        self.places = places
        super.init()
        pan.maximumNumberOfTouches = 1
        pan.delegate = self
        pan.addTarget(self, action: #selector(dragged))
        host.addGestureRecognizer(pan)
    }

    func layout() {
        guard lastSize != host.bounds.size else { return }
        lastSize = host.bounds.size
        render()
    }

    func setOpen(_ open: Bool, _ target: SidePlace, animated: Bool = true) {
        if open {
            guard place == nil || place === target, target.canOpen() else { return }
            place = target
        }
        guard place === target else { return }
        host.endEditing(true)
        target.motion.settle(open: open, animated: animated && !UIAccessibility.isReduceMotionEnabled)
        render()
    }

    // MARK: The finger

    func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        var view = touch.view
        while let v = view, v !== host {
            if v is UITextField || (v as? UITextView)?.isEditable == true { return false }
            if let scroll = v as? UIScrollView, scroll.contentSize.width > scroll.bounds.width + 1 {
                return false
            }
            view = v.superview
        }
        return true
    }

    // SwiftUI creates the scrollers dynamically and replaces them when a
    // new thread opens: whatever scrolls up and down waits for this pan.
    func gestureRecognizer(_ recognizer: UIGestureRecognizer,
                           shouldBeRequiredToFailBy other: UIGestureRecognizer) -> Bool {
        guard let scroll = other.view as? UIScrollView, other === scroll.panGestureRecognizer,
              scroll.contentSize.width <= scroll.bounds.width + 1 else { return false }
        return scroll.isDescendant(of: thread) || places.contains { scroll.isDescendant(of: $0.scrolls) }
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        let v = pan.velocity(in: host)
        guard abs(v.x) > abs(v.y) else { return false }
        if let place { return place.canLeave() }
        place = places.first { $0.way * v.x > 0 && $0.canOpen() }
        return place != nil
    }

    @objc private func dragged() {
        guard let place else { return }
        let width = host.bounds.width
        switch pan.state {
        case .began:
            host.endEditing(true)
            place.motion.begin()
            fallthrough
        case .changed:
            place.motion.drag(translation: place.way * pan.translation(in: host).x, width: width)
        case .ended, .cancelled, .failed:
            place.motion.end(velocityX: place.way * pan.velocity(in: host).x, width: width, cancelled: pan.state != .ended)
            if UIAccessibility.isReduceMotionEnabled {
                place.motion.settle(open: place.motion.target == 1, animated: false)
            }
        default:
            return
        }
        render()
    }

    // MARK: A frame

    private func render() {
        let reduced = UIAccessibility.isReduceMotionEnabled
        for place in places {
            let motion = place.motion, isAway = place.isAway
            place.apply(SidePlace.Pose(
                progress: reduced && motion.progress > 0 ? 1 : motion.progress,
                offset: reduced ? 0 : place.way * motion.horizontalOffset(width: host.bounds.width),
                words: motion.listOpacity, tools: motion.toolsOpacity))
            let hadArrived = place.view.isUserInteractionEnabled && !place.view.isHidden
            place.view.isUserInteractionEnabled = motion.isOpen
            if place.view.isHidden != isAway {
                place.view.isHidden = isAway
                place.visibilityChanged?(!isAway)
            }
            if motion.isOpen, !hadArrived { place.arrived?() }
        }
        if place?.isAway == true { place = nil }
        thread.isUserInteractionEnabled = place == nil
        thread.accessibilityElementsHidden = place != nil
        // The thread recedes about its centre. A transform on the view itself
        // would move it off the screen's edges, and SwiftUI would lay it out
        // again for the safe area it lost.
        let scale = 1 - Self.recede * (reduced ? 0 : place?.motion.progress ?? 0)
        thread.layer.sublayerTransform = CATransform3DMakeScale(scale, scale, 1)

        let needsFrames = place?.motion.needsFrames == true
        if needsFrames && displayLink == nil {
            let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
            link.preferredFrameRateRange = .full
            previousTime = CACurrentMediaTime()
            link.add(to: .main, forMode: .common)
            displayLink = link
        } else if !needsFrames {
            displayLink?.invalidate()
            displayLink = nil
        }
    }

    @objc private func tick(_ link: CADisplayLink) {
        let now = link.targetTimestamp
        // The thread that was picked is built in the first frame, which
        // takes as long as many. The list leaves after it, not during it.
        place?.motion.advance(by: min(max(0, now - previousTime), 1 / 30))
        previousTime = now
        render()
    }
}
