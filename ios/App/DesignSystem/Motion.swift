import SwiftUI

/// The prototype's motion rules.
///
/// - Navigation uses one curve, cubic-bezier(.32,.72,0,1), 500 ms. No bounce:
///   panels are heavy.
/// - Things that ask for the user (sheet, toast, control bar) overshoot
///   slightly: they are arriving, not navigating.
/// - Every press scales to .88–.96 with a springy release.
/// - Streamed and landing rows rise 14 pt.
/// - The ambient glow drifts on 15–23 s loops and fades between hues over 1.4 s.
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

    /// A change of state colour on a control or a ring (the glow has its
    /// own, slower `hueFade`).
    static let tone: Animation = .easeInOut(duration: 0.6)

    /// The ambient glow's hue change.
    static let hueFade: Animation = .easeInOut(duration: 1.4)

    /// The distance a landing row rises.
    static let riseDistance: CGFloat = 14
}

extension AnyTransition {
    /// A row that rises 14 pt as it fades in.
    static var rise: AnyTransition {
        .asymmetric(
            insertion: .opacity.combined(with: .offset(y: Motion.riseDistance)),
            removal: .opacity
        )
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
