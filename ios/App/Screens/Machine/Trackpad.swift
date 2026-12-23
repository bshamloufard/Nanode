import SwiftUI
import UIKit

/// A laptop's trackpad, while the user drives: a paler patch of the glass.
struct Trackpad: View {
    /// What each touch does, while nothing has been done yet this visit.
    var showsLegend: Bool
    /// The finger slid by this many points: the pointer moves (the panel applies the gain).
    let move: (CGSize) -> Void
    /// A tap: a left click where the pointer is.
    let click: () -> Void
    /// A tap with two fingers, or the key in the corner.
    let rightClick: () -> Void
    /// Two fingers slid by this many points (their centroid): the panel scrolls.
    let scroll: (CGSize) -> Void
    /// The left button went down (true) or up (false): a hold, then a slide.
    let hold: (Bool) -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack(alignment: .bottomLeading) {
            Color.white.opacity(0.045)
                .contentShape(.rect)
                .overlay {
                    if showsLegend { legend.transition(.opacity) }
                }
                .animation(Motion.dismiss(reduced: reduceMotion), value: showsLegend)
                .gesture(TrackpadTouches(move: move, click: click, rightClick: rightClick, scroll: scroll, hold: hold))
                .accessibilityElement()
                .accessibilityLabel("Trackpad")
                .accessibilityAddTraits(.isButton)
                .accessibilityAction(.default, click)
                .accessibilityAction(named: "Click", click)
                .accessibilityAction(named: "Right click", rightClick)
            Button(action: rightClick) { ChipLabel(text: "Right click") }
                .buttonStyle(.press())
                .padding([.leading, .bottom], Spacing.m)
        }
        .clipShape(.rounded(34))
    }

    private var legend: some View {
        VStack(spacing: Spacing.xs) {
            Text("Slide to move, tap to click")
            Text("Two fingers to scroll")
            Text("Hold, then slide to drag")
        }
        .type(.callout)
        .foregroundStyle(Palette.textTertiary)
        .multilineTextAlignment(.center)
        .padding(Layout.cardPadding)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

// MARK: - The surface's touches

/// Hands the surface's touches to `TrackpadRecognizer`.
private struct TrackpadTouches: UIGestureRecognizerRepresentable {
    let move: (CGSize) -> Void
    let click: () -> Void
    let rightClick: () -> Void
    let scroll: (CGSize) -> Void
    let hold: (Bool) -> Void

    func makeUIGestureRecognizer(context: Context) -> TrackpadRecognizer {
        let recognizer = TrackpadRecognizer()
        updateUIGestureRecognizer(recognizer, context: context)
        return recognizer
    }

    func updateUIGestureRecognizer(_ recognizer: TrackpadRecognizer, context: Context) {
        recognizer.move = move
        recognizer.click = click
        recognizer.rightClick = rightClick
        recognizer.scroll = scroll
        recognizer.hold = hold
    }
}

/// A laptop's trackpad: slide to move, tap to click, hold then drag, two
/// fingers to scroll. It reports through its closures rather than its
/// state, and begins the moment a finger lands, so a pan further up (the
/// one that slides the panel away) never takes a drag that started here.
private final class TrackpadRecognizer: UIGestureRecognizer {
    var move: (CGSize) -> Void = { _ in }
    var click: () -> Void = {}
    var rightClick: () -> Void = {}
    var scroll: (CGSize) -> Void = { _ in }
    var hold: (Bool) -> Void = { _ in }

    /// How far a finger may wander and still tap or hold. Less than a
    /// pan's 10 pt, because the pointer would lag the finger by all of it.
    private static let slop: CGFloat = 4
    /// How long a finger rests before the left button goes down.
    private static let holdDelay: Duration = .milliseconds(300)

    private enum Phase {
        case idle
        /// One finger, still within the slop: a tap or a hold so far.
        case touching
        /// One finger moving the pointer.
        case sliding
        /// One finger with the left button down.
        case holding
        /// Two fingers that came down together, still within the slop: a
        /// right click so far.
        case pairing
        /// Two or more fingers on the move.
        case scrolling
    }

    private var phase = Phase.idle
    private var fingers: Set<UITouch> = []
    /// Where the one finger landed, to measure the slop from.
    private var landing = CGPoint.zero
    /// The last point reported from: the one finger, or the centroid.
    private var reference = CGPoint.zero
    private var holdTimer: Task<Void, Never>?

    init() {
        super.init(target: nil, action: nil)
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        fingers.formUnion(touches)
        if state == .possible { state = .began }
        if fingers.count == 1 {
            phase = .touching
            landing = point
            reference = landing
            startHoldTimer()
        } else {
            holdTimer?.cancel()
            if phase == .holding { hold(false) }
            phase = (phase == .touching || phase == .idle) && fingers.count == 2 ? .pairing : .scrolling
            landing = point
            reference = landing
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
        let now = point
        let delta = CGSize(width: now.x - reference.x, height: now.y - reference.y)
        switch phase {
        case .touching:
            guard hypot(now.x - landing.x, now.y - landing.y) > Self.slop else { return }
            holdTimer?.cancel()
            phase = .sliding
            move(delta)
        case .sliding, .holding:
            move(delta)
        case .pairing:
            guard hypot(now.x - landing.x, now.y - landing.y) > Self.slop else { return }
            phase = .scrolling
            scroll(delta)
        case .scrolling:
            scroll(delta)
        case .idle:
            return
        }
        reference = now
        state = .changed
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
        fingers.subtract(touches)
        if fingers.isEmpty {
            if phase == .touching { click() }
            if phase == .pairing { rightClick() }
            state = .ended
        } else {
            // A finger of several lifted: the rest carry on from where they
            // are, so neither the pointer nor the page jumps. The two of a
            // right click never lift in the same instant.
            if fingers.count == 1, phase == .scrolling { phase = .sliding }
            landing = point
            reference = landing
        }
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) {
        state = .cancelled
    }

    /// However the touches ended (a lift, a cancel, the recognizer turned
    /// off), the button comes up and the next touch starts afresh.
    override func reset() {
        super.reset()
        holdTimer?.cancel()
        holdTimer = nil
        if phase == .holding { hold(false) }
        phase = .idle
        fingers.removeAll()
    }

    /// The one finger, or the centroid of several. On the screen and not on
    /// the pad, which gives under them.
    private var point: CGPoint {
        guard !fingers.isEmpty else { return reference }
        let sum = fingers.reduce(CGPoint.zero) { sum, touch in
            let p = touch.location(in: nil)
            return CGPoint(x: sum.x + p.x, y: sum.y + p.y)
        }
        let n = CGFloat(fingers.count)
        return CGPoint(x: sum.x / n, y: sum.y / n)
    }

    private func startHoldTimer() {
        holdTimer?.cancel()
        holdTimer = Task { [weak self] in
            try? await Task.sleep(for: Self.holdDelay)
            guard !Task.isCancelled, let self, self.phase == .touching else { return }
            self.phase = .holding
            self.hold(true)
        }
    }
}
