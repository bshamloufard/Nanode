import SwiftUI

/// The arrow keys in one key. A touch opens a pad of four arrows above it;
/// sliding towards one presses it, holding repeats it, lifting ends it.
///
/// The pad is drawn outside the key's own bounds, over whatever is above
/// the row, and takes no room in it: the row must sit above that content
/// in z-order for the pad to show.
struct ArrowKey: View {
    enum Direction: CaseIterable, Sendable { case up, down, left, right }

    /// One arrow. Called when a slide first picks a direction, and again
    /// ten times a second once it has been held 0.4 s.
    let press: (Direction) -> Void
    /// The finger lifted: the hold is over.
    var lifted: () -> Void = {}

    @GestureState private var touching = false
    @State private var aimed: Direction?
    @State private var repeating: Task<Void, Never>?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// The pad's side: three discs across.
    nonisolated private static let padSide: CGFloat = 108
    /// The disc under the pressed arrow: a third of the pad.
    nonisolated private static let discSide: CGFloat = padSide / 3
    /// How far the finger moves before an arrow is pressed, so a touch
    /// that only opens the pad sends nothing.
    nonisolated private static let deadZone: CGFloat = 12
    /// A held arrow waits this long before it repeats, as a keyboard does.
    nonisolated private static let repeatDelay: Duration = .milliseconds(400)
    /// Then it repeats ten times a second.
    nonisolated private static let repeatInterval: Duration = .milliseconds(100)
    /// From the pad's bottom to the key's top: 8 pt to the drawn cap, plus
    /// the 4 pt of target around it.
    nonisolated private static let padLift: CGFloat = Spacing.s + (Layout.tapTarget - Layout.control) / 2

    var body: some View {
        Image(systemName: "arrow.up.and.down.and.arrow.left.and.right")
            .icon(.small)
            .keyFace(isOn: touching)
            .modifier(PressEffect(isPressed: touching, depth: .icon))
            .contentShape(.rect)
            .overlay(alignment: .top) {
                if touching {
                    pad
                        .offset(y: -(Self.padSide + Self.padLift))
                        .transition(reduceMotion ? .opacity : .pop)
                }
            }
            .animation(Motion.pressDown, value: touching)
            // The pad overhangs the keys beside it; it draws over them.
            .zIndex(1)
            .gesture(
                DragGesture(minimumDistance: 0)
                    .updating($touching) { _, touching, _ in touching = true }
                    .onChanged { aim(Self.direction(of: $0.translation)) }
            )
            // Ended or cancelled: the gesture state resets either way.
            .onChange(of: touching) { _, now in
                if !now { lift() }
            }
            .onDisappear { repeating?.cancel() }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Arrow keys")
            .accessibilityActions {
                ForEach(Direction.allCases, id: \.self) { direction in
                    Button(direction.spoken) {
                        press(direction)
                        lifted()
                    }
                }
            }
    }

    private var pad: some View {
        ZStack {
            ForEach(Direction.allCases, id: \.self) { direction in
                let pressed = direction == aimed
                Image(systemName: direction.chevron)
                    .icon(.small)
                    .foregroundStyle(pressed ? Palette.onPrimary : Palette.textSecondary)
                    .frame(width: Self.discSide, height: Self.discSide)
                    .background {
                        if pressed { Circle().fill(Palette.text) }
                    }
                    .offset(x: direction.unit.width * Self.discSide, y: direction.unit.height * Self.discSide)
            }
        }
        .frame(width: Self.padSide, height: Self.padSide)
        .background(Palette.raised, in: .rounded(Radius.bar))
        .outlined(in: .rounded(Radius.bar))
        .elevation()
        .animation(Motion.pressDown, value: aimed)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    /// The direction a slide points, by its longer axis, once it is past
    /// the dead zone.
    private static func direction(of slide: CGSize) -> Direction? {
        guard hypot(slide.width, slide.height) > deadZone else { return nil }
        if abs(slide.width) > abs(slide.height) {
            return slide.width > 0 ? .right : .left
        }
        return slide.height > 0 ? .down : .up
    }

    /// Presses a new direction at once and starts its repeat, or stops
    /// pressing when the finger is back in the dead zone.
    private func aim(_ direction: Direction?) {
        guard direction != aimed else { return }
        aimed = direction
        repeating?.cancel()
        repeating = nil
        guard let direction else { return }
        press(direction)
        repeating = Task {
            try? await Task.sleep(for: Self.repeatDelay)
            while !Task.isCancelled {
                press(direction)
                try? await Task.sleep(for: Self.repeatInterval)
            }
        }
    }

    private func lift() {
        repeating?.cancel()
        repeating = nil
        aimed = nil
        lifted()
    }
}

extension ArrowKey.Direction {
    fileprivate var chevron: String {
        switch self {
        case .up: "chevron.up"
        case .down: "chevron.down"
        case .left: "chevron.left"
        case .right: "chevron.right"
        }
    }

    fileprivate var spoken: String {
        switch self {
        case .up: "Up"
        case .down: "Down"
        case .left: "Left"
        case .right: "Right"
        }
    }

    /// Where its chevron sits on the pad, in discs from the centre.
    fileprivate var unit: CGSize {
        switch self {
        case .up: CGSize(width: 0, height: -1)
        case .down: CGSize(width: 0, height: 1)
        case .left: CGSize(width: -1, height: 0)
        case .right: CGSize(width: 1, height: 0)
        }
    }
}
