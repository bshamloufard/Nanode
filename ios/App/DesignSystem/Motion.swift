import SwiftUI

/// The prototype's motion rules.
///
/// - SwiftUI navigation uses cubic-bezier(.32,.72,0,1) over 500 ms.
///   The thread list uses the interruptible spring in SidebarMotion.
/// - Things that ask for the user (sheet, toast, control bar) overshoot
///   slightly: they are arriving, not navigating.
/// - Every press scales to .88–.96 with a springy release.
/// - Streamed and landing rows rise 14 pt.
/// - Nothing drifts or loops for decoration: what repeats (a pulsing dot,
///   a ringing dot, the thinking shimmer) says something is happening.
enum Motion {
    /// The navigation curve's control points.
    static let navCurve = (x1: 0.32, y1: 0.72, x2: 0.0, y2: 1.0)
    static let navDuration: Double = 0.5
    static let reducedDuration: Double = 0.2

    /// Navigation: panels, screens.
    static func navigation(reduced: Bool = false, duration: Double? = nil) -> Animation {
        let d = reduced ? reducedDuration : (duration ?? navDuration)
        return .timingCurve(navCurve.x1, navCurve.y1, navCurve.x2, navCurve.y2, duration: d)
    }

    /// Things that arrive for the user: sheet, toast, control bar.
    static func arrive(reduced: Bool = false) -> Animation {
        reduced ? .easeOut(duration: reducedDuration) : .spring(duration: 0.6, bounce: 0.22)
    }

    /// A smaller arrival: the toast.
    static func pop(reduced: Bool) -> Animation {
        reduced ? .easeOut(duration: reducedDuration) : .spring(duration: 0.5, bounce: 0.3)
    }

    /// What the toast is on its way in and out: a little smaller, a little
    /// higher. With Reduce Motion it stays where it is and only fades.
    static func toastAway(reduced: Bool) -> (scale: CGFloat, rise: CGFloat) {
        reduced ? (1, 0) : (0.9, 16)
    }

    /// How far a pill over a page moves as it comes and goes; with Reduce
    /// Motion it only fades.
    static func pillRise(reduced: Bool) -> CGFloat {
        reduced ? 0 : Spacing.s
    }

    /// The release of a press.
    static let pressRelease: Animation = .spring(duration: 0.3, bounce: 0.5)
    static let pressDown: Animation = .easeOut(duration: 0.12)

    /// Rows that land in a list, and the rows that make room for them.
    static func rise(reduced: Bool = false) -> Animation {
        navigation(reduced: reduced)
    }

    /// A sheet or an expanded panel going away: the navigation curve, a
    /// little quicker.
    static func dismiss(reduced: Bool = false) -> Animation {
        navigation(reduced: reduced, duration: 0.45)
    }

    /// A row opening or closing in place (an inline editor, a disclosure).
    static let disclose: Animation = .snappy(duration: 0.3)

    /// A change of state: a mark's colour, the focus ring, a card that
    /// resolves.
    static let tone: Animation = .easeInOut(duration: 0.6)

    /// One thing giving way to another in its place: the old one leaves,
    /// then the new one lands. Marks, words and rows all do it like this.
    static let swapOutDuration: Double = 0.12
    static let swapOut: Animation = .easeIn(duration: swapOutDuration)
    static let swapIn: Animation = .easeOut(duration: 0.24).delay(swapOutDuration)

    /// What fits itself to its words (the header's glass) takes its new
    /// width between the two, and is all but there after `refitDuration`.
    static let refit: Animation = disclose.delay(swapOutDuration)
    static let refitDuration: Double = 0.15

    /// Something going out of focus, or coming into it.
    static let focus = Spring(duration: 2 * .pi / 10, bounce: 0)

    /// The header growing into its panel.
    static let grow = Spring(duration: 2 * .pi / 13, bounce: 0)

    /// The composer making way for a question's answers.
    static let answers = Spring(duration: 2 * .pi / 11, bounce: 0)

    /// What covered something, gone from it at once.
    static let cover: Animation = .easeOut(duration: 0.1)

    /// What came by itself and goes by itself: the toast, the string.
    static let leave: Animation = .easeOut(duration: 0.3)

    /// How long the words of a decision must have stood before a tap on it
    /// counts: a tap meant for what was there before must never approve
    /// something, or take control. A guard, not a matter of taste: it is
    /// never shortened, by Reduce Motion or otherwise.
    static let guardDelay: Duration = .milliseconds(500)

    /// A page that was got ready out of sight, coming into it.
    static let reveal: Animation = .easeOut(duration: 0.2)

    /// How soon a page that glides on is there (the response of a spring
    /// without overshoot).
    static let glideResponse: CGFloat = 0.55

    /// The distance a landing row rises.
    static let riseDistance: CGFloat = 14
}

extension AnyTransition {
    /// A row that rises 14 pt as it fades in. The rows below are still
    /// moving out of its place, so it is uncovered only as far as they
    /// have: a tall picture's caption never shows through the row it
    /// pushes on.
    static var rise: AnyTransition { AnyTransition(Rise()) }

    /// One mark giving way to another in the same slot (a step's working
    /// blocks to its check): the old one is gone before the new one shows.
    /// A crossfade would draw the two over each other, and they are
    /// different shapes.
    static var swap: AnyTransition {
        let small = AnyTransition.opacity.combined(with: .scale(scale: 0.7))
        return .asymmetric(insertion: small.animation(Motion.swapIn), removal: small.animation(Motion.swapOut))
    }

    /// Words giving way to others in the same place, in the same order: a
    /// crossfade of two sentences can be read as neither.
    static var words: AnyTransition {
        .asymmetric(insertion: .focus.animation(Motion.swapIn), removal: .focus.animation(Motion.swapOut))
    }

    /// Out of focus and gone, or back.
    static var focus: AnyTransition { .modifier(active: Soft(amount: 1, opacity: 0), identity: Soft(amount: 0, opacity: 0)) }

    /// The same for words that something fits itself to: the new ones come
    /// once it has the room for them (`Motion.refit`), so that its edge
    /// never passes through a word.
    static var fittedWords: AnyTransition {
        .asymmetric(
            insertion: .opacity.animation(Motion.swapIn.delay(Motion.refitDuration)),
            removal: .opacity.animation(Motion.swapOut))
    }

    /// A pill over a page: it comes a little way out of the page's edge.
    static func pill(from edge: VerticalEdge = .bottom, reduced: Bool) -> AnyTransition {
        let rise = Motion.pillRise(reduced: reduced)
        return .opacity.combined(with: .offset(y: edge == .bottom ? rise : -rise))
    }

    /// A pop for cards that arrive (the prototype's tern-pop).
    static var pop: AnyTransition {
        .asymmetric(insertion: .opacity.combined(with: .scale(scale: 0.92)), removal: .opacity)
    }
}

private struct Rise: Transition {
    func body(content: Content, phase: TransitionPhase) -> some View {
        content.modifier(Landing(phase: phase))
    }
}

/// Where a row is in its `Rise`.
private struct Landing: ViewModifier {
    let phase: TransitionPhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .offset(y: phase == .willAppear && !reduceMotion ? Motion.riseDistance : 0)
            // It moves with what moves the rows below.
            .clipShape(Uncovered(share: phase == .willAppear ? 0 : 1))
            .animation(phase == .didDisappear ? Motion.swapOut : Motion.swapIn) {
                $0.opacity(phase.isIdentity ? 1 : 0)
            }
    }
}

/// A row's top part, and all of it with what it draws outside its bounds
/// once there is nothing left to uncover.
private nonisolated struct Uncovered: Shape {
    var share: CGFloat

    var animatableData: CGFloat {
        get { share }
        set { share = newValue }
    }

    func path(in rect: CGRect) -> Path {
        let outside: CGFloat = 100
        var shown = rect.insetBy(dx: -outside, dy: -outside)
        if share < 1 { shown.size.height = outside + rect.height * share }
        return Path(shown)
    }
}

/// Rises 14 pt and fades in once when it first appears. Use for views that
/// are created by navigation rather than inserted into a list (where the
/// `.rise` transition does the job).
struct RiseOnAppear: ViewModifier {
    var delay: Double = 0
    @State private var shown = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .opacity(shown ? 1 : 0)
            .offset(y: shown || reduceMotion ? 0 : Motion.riseDistance)
            .onAppear {
                guard !shown else { return }
                withAnimation(Motion.rise(reduced: reduceMotion).delay(delay)) { shown = true }
            }
    }
}

/// Out of focus: blur means "not now".
struct Soft: ViewModifier {
    /// 0 sharp … 1 as soft as it gets.
    var amount: CGFloat
    /// How much of it still shows then.
    var opacity: Double
    var blur: CGFloat = 4.3

    func body(content: Content) -> some View {
        content
            .blur(radius: blur * amount)
            .opacity(1 - amount * (1 - opacity))
    }
}

extension View {
    func soft(_ amount: CGFloat, opacity: Double = 0, blur: CGFloat = 4.3) -> some View {
        modifier(Soft(amount: amount, opacity: opacity, blur: blur))
    }

    /// Not what the reader turned to: soft, and as a rule it takes no taps.
    func off(_ isOff: Bool, blur: CGFloat = 4.3, takesTaps: Bool = false) -> some View {
        soft(isOff ? 1 : 0, opacity: 0.38, blur: blur)
            .animation(.spring(Motion.focus), value: isOff)
            .allowsHitTesting(!isOff || takesTaps)
    }

    func riseOnAppear(delay: Double = 0) -> some View { modifier(RiseOnAppear(delay: delay)) }
}
