import QuartzCore
import SwiftUI

/// The prototype's motion rules.
///
/// - Navigation uses one curve, cubic-bezier(.32,.72,0,1), 500 ms. No bounce:
///   panels are heavy. The thread list is the one exception
///   (`sidebarCurve`): its blur and its list take turns.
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

    /// The initial slope of the navigation curve (dy/dx at t = 0). A settle
    /// that should start at the finger's speed lasts
    /// `slope * distance / speed`.
    static let navInitialSlope: Double = navCurve.y1 / navCurve.x1

    /// The thread list opening and closing, played frame by frame. It
    /// leaves at `startSpeed` (1 is the curve's average speed), so a
    /// release carries on at the finger's speed and a tap starts at once,
    /// and it lands softly. Opening lands on the list settling, a long
    /// glide; closing lands on the panel coming back into focus, which a
    /// long glide drags out, so closing is shorter and lands sooner. (The
    /// navigation curve is most of the way there in its first tenth, which
    /// would spend the blur and the list in a blink and leave a slow tail.)
    static func sidebarCurve(startSpeed: Double, opening: Bool) -> UnitCurve {
        .bezier(
            startControlPoint: UnitPoint(x: 0.25, y: min(1, 0.25 * max(1, startSpeed))),
            endControlPoint: UnitPoint(x: opening ? 0.15 : 0.35, y: 1))
    }
    /// How long the thread list takes to settle, however far it has to go.
    static func sidebarDuration(opening: Bool) -> Double { opening ? 0.42 : 0.3 }

    /// The thread list and its bottom row appearing over the blurred panel,
    /// and going. Short enough that the list is never read half there.
    static let listAppear: Animation = .easeOut(duration: 0.18)

    /// Things that arrive for the user: sheet, toast, control bar.
    static func arrive(reduced: Bool = false) -> Animation {
        reduced ? .easeOut(duration: reducedDuration) : .spring(duration: 0.6, bounce: 0.22)
    }

    /// A smaller arrival: the toast.
    static func pop(reduced: Bool = false) -> Animation {
        reduced ? .easeOut(duration: reducedDuration) : .spring(duration: 0.5, bounce: 0.3)
    }

    /// The release of a press.
    static let pressRelease: Animation = .spring(duration: 0.3, bounce: 0.5)
    static let pressDown: Animation = .easeOut(duration: 0.12)

    /// Rows that land in the timeline or the steps card.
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

    /// One mark giving way to another in its slot: the old one leaves,
    /// then the new one lands (`AnyTransition.swap`).
    static let swapOut: Animation = .easeIn(duration: 0.12)
    static let swapIn: Animation = .easeOut(duration: 0.24).delay(0.12)

    /// How a landing row fades in (`AnyTransition.rise`).
    static let riseFade: Animation = .easeIn(duration: 0.25)

    /// The distance a landing row rises.
    static let riseDistance: CGFloat = 14
}

extension AnyTransition {
    /// A row that rises 14 pt as it fades in. The fade starts slowly: the
    /// rows below are still moving out of its place, and it would show
    /// through them (a new message over the thread's status row).
    static var rise: AnyTransition {
        .asymmetric(
            insertion: .opacity.animation(Motion.riseFade).combined(with: .offset(y: Motion.riseDistance)),
            removal: .opacity
        )
    }

    /// One mark giving way to another in the same slot (a step's working
    /// blocks to its check): the old one is gone before the new one shows.
    /// A crossfade would draw the two over each other, and they are
    /// different shapes.
    static var swap: AnyTransition {
        let small = AnyTransition.opacity.combined(with: .scale(scale: 0.7))
        return .asymmetric(insertion: small.animation(Motion.swapIn), removal: small.animation(Motion.swapOut))
    }

    /// A pop for cards that arrive (the prototype's tern-pop).
    static var pop: AnyTransition {
        .asymmetric(insertion: .opacity.combined(with: .scale(scale: 0.92)), removal: .opacity)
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

extension View {
    func riseOnAppear(delay: Double = 0) -> some View { modifier(RiseOnAppear(delay: delay)) }
}

/// Holds the display at its full rate while a panel moves.
///
/// Core Animation lowers the frame rate as an animation slows, so a
/// panel's settle drops to 60 Hz for its last, slowest stretch, and a drag
/// runs at whatever rate the touches arrive. A panel is the largest thing
/// that moves in the app, under the finger: Apple's guidance for such
/// "high-impact" motion is to ask for 80–120 Hz while it lasts, and only
/// then. Each hold is released when its motion ends; with none, nothing
/// runs. Needs `CADisableMinimumFrameDurationOnPhone` (Info.plist).
@MainActor
final class FullFrameRate {
    static let shared = FullFrameRate()

    private var holds = 0
    private var link: CADisplayLink?

    func hold() {
        holds += 1
        guard link == nil else { return }
        let link = CADisplayLink(target: self, selector: #selector(frame))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    func release() {
        holds = max(0, holds - 1)
        guard holds == 0 else { return }
        link?.invalidate()
        link = nil
    }

    /// The link only asks for the rate; the frame's work is SwiftUI's.
    @objc private func frame(_ link: CADisplayLink) {}
}
