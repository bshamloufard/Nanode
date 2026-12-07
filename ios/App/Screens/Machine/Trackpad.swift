import SwiftUI
import UIKit

/// The lower half while the user drives the machine: a laptop's trackpad, the size of the keyboard it trades places with.
struct Trackpad: View {
    /// The legend in the middle; the panel hides it after the first move of a visit.
    var showsLegend: Bool
    /// The finger slid by this many points: the pointer moves (the panel applies the gain).
    let move: (CGSize) -> Void
    /// A tap: a left click where the pointer is.
    let click: () -> Void
    let rightClick: () -> Void
    /// Two fingers slid by this many points (their centroid): the panel scrolls.
    let scroll: (CGSize) -> Void
    /// The left button went down (true) or up (false): hold-then-drag, and the Click key held.
    let hold: (Bool) -> Void
    /// The terminal key: bring the terminal in front.
    let showTerminal: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 0) {
            surface
            BottomRowLayout(spacing: Layout.barInset) {
                ClickKey(hold: hold)
                Button("Right click", action: rightClick)
                    .buttonStyle(KeyStyle())
                Button(action: showTerminal) {
                    Glyph("terminal", size: .medium, color: Palette.textStrong)
                }
                .buttonStyle(KeyStyle())
                .accessibilityLabel("Terminal. Brings the terminal in front")
            }
            .frame(height: Layout.largeControl)
            .padding([.horizontal, .bottom], Layout.barInset)
        }
        .card()
        .outlined(in: .rounded(Radius.card))
    }

    /// Everything above the bottom row takes the touches of a laptop's trackpad.
    private var surface: some View {
        Color.clear
            .contentShape(.rect)
            .overlay {
                if showsLegend { legend.transition(.opacity) }
            }
            .animation(Motion.dismiss(reduced: reduceMotion), value: showsLegend)
            .gesture(TrackpadTouches(move: move, click: click, scroll: scroll, hold: hold))
            .accessibilityElement()
            .accessibilityLabel("Trackpad")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction(.default, click)
            .accessibilityAction(named: "Click", click)
            .accessibilityAction(named: "Right click", rightClick)
    }

    private var legend: some View {
        VStack(spacing: Spacing.m) {
            Glyph("cursorarrow", size: .large, color: Palette.textFaint)
            VStack(spacing: Spacing.xs) {
                Text("Slide to move · tap to click")
                Text("Two fingers to scroll · hold, then drag")
            }
            .type(.callout)
            .foregroundStyle(Palette.textTertiary)
            .multilineTextAlignment(.center)
        }
        .padding(Layout.cardPadding)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

// MARK: - The bottom row

/// Click holds the left button for as long as it is pressed, so one thumb
/// can hold while the other hand slides on the surface.
private struct ClickKey: View {
    let hold: (Bool) -> Void
    @GestureState private var pressed = false
    /// What the machine was last told, so every down has exactly one up,
    /// however the press ends.
    @State private var down = false

    var body: some View {
        Text("Click")
            .keyFace(pressed: pressed)
            .gesture(DragGesture(minimumDistance: 0).updating($pressed) { _, pressed, _ in pressed = true })
            .onChange(of: pressed) { _, pressed in send(pressed) }
            // A press the view outlives is still let go.
            .onDisappear { send(false) }
            .accessibilityAddTraits(.isButton)
            .accessibilityAction {
                send(true)
                send(false)
            }
    }

    private func send(_ pressed: Bool) {
        guard pressed != down else { return }
        down = pressed
        hold(pressed)
    }
}

/// Right click and the terminal key: a tap.
private struct KeyStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.keyFace(pressed: configuration.isPressed)
    }
}

private extension View {
    /// A key of the bottom row. A press lightens its fill.
    func keyFace(pressed: Bool) -> some View {
        type(.rowTitle)
            .foregroundStyle(Palette.textStrong)
            .lineLimit(1)
            .minimumScaleFactor(0.8)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(pressed ? Palette.fillStrong : Palette.fill, in: .rounded(Radius.row))
            .contentShape(.rounded(Radius.row))
            .modifier(PressEffect(isPressed: pressed))
    }
}

/// The bottom row's widths: the last key is square, and the two before it
/// share what is left, three fifths to Click and the rest to Right click.
private struct BottomRowLayout: SwiftUI.Layout {
    var spacing: CGFloat
    /// Click's share of the width the square key leaves.
    private static let clickShare: CGFloat = 3 / 5

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        proposal.replacingUnspecifiedDimensions()
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let square = bounds.height
        let shared = max(0, bounds.width - square - spacing * 2)
        let widths = [shared * Self.clickShare, shared * (1 - Self.clickShare), square]
        var x = bounds.minX
        for (subview, width) in zip(subviews, widths) {
            subview.place(
                at: CGPoint(x: x, y: bounds.minY),
                proposal: ProposedViewSize(width: width, height: bounds.height)
            )
            x += width + spacing
        }
    }
}

// MARK: - The surface's touches

/// Hands the surface's touches to `TrackpadRecognizer`.
private struct TrackpadTouches: UIGestureRecognizerRepresentable {
    let move: (CGSize) -> Void
    let click: () -> Void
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
        /// Two or more fingers.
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
            phase = .scrolling
            reference = point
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
            state = .ended
        } else {
            // A finger of several lifted: the rest carry on from where they
            // are, so neither the pointer nor the page jumps.
            if fingers.count == 1 { phase = .sliding }
            reference = point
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

    /// The one finger, or the centroid of several.
    private var point: CGPoint {
        guard !fingers.isEmpty else { return reference }
        let sum = fingers.reduce(CGPoint.zero) { sum, touch in
            let p = touch.location(in: view)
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
