import SwiftUI

/// A scroll view that opens at its end and stays there while its content
/// grows, for as long as the reader is there. Moving away stops it, so
/// reading back is never pulled forward; reaching the end again, or setting
/// `following`, goes back to the end and resumes. The timeline and a task's
/// output both read this way.
///
/// Rows should span the scroll view and keep their margin inside: the
/// position holds on to a row by its frame, which lines up its leading
/// edge too.
private struct FollowsEnd: ViewModifier {
    @Binding var position: ScrollPosition
    @Binding var following: Bool

    @State private var atEnd = true
    @State private var opened = false
    @State private var phase: ScrollPhase = .idle
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .scrollPosition($position)
            .onScrollGeometryChange(for: Place.self) { geo in
                let viewport = geo.containerSize.height - geo.contentInsets.bottom
                return Place(
                    contentHeight: geo.contentSize.height,
                    viewport: viewport,
                    end: max(-geo.contentInsets.top, geo.contentSize.height - viewport),
                    toEnd: (geo.contentSize.height - viewport - geo.contentOffset.y).rounded()
                )
            } action: { old, new in
                if !opened, new.contentHeight > 0 {
                    // Open at the end, at the exact offset: content shorter
                    // than the screen stays at the top. (defaultScrollAnchor(
                    // .bottom, for: .initialOffset) misplaces it.)
                    opened = true
                    position.scrollTo(y: new.end)
                    return
                }
                atEnd = new.toEnd <= Self.reach
                if atEnd {
                    following = true
                } else if phase == .animating, new.contentHeight <= old.contentHeight,
                          new.viewport == old.viewport, new.toEnd > old.toEnd {
                    // A scroll no finger made is taking the page away from
                    // the end, and nothing grew or resized: the status
                    // bar's tap to the top, or an assistive scroll. Our own
                    // scrolls only ever close the distance. Let go at once,
                    // so new content does not pull the page back.
                    following = false
                }
                if following, new.contentHeight > old.contentHeight {
                    scroll { position.scrollTo(y: new.end) }
                }
            }
            .onScrollPhaseChange { old, new in
                phase = new
                // A finger decides directly: where it leaves the page is
                // where the reader wants to be. A page at rest is never
                // taken for the reader leaving, whatever its layout does.
                let byFinger: [ScrollPhase] = [.tracking, .interacting, .decelerating]
                if byFinger.contains(new) || (byFinger.contains(old) && new == .idle) {
                    following = atEnd
                }
            }
            .onChange(of: following) { _, now in
                // Asked to follow again from somewhere back: go to the end.
                guard now, !atEnd else { return }
                scroll { position.scrollTo(edge: .bottom) }
            }
    }

    /// How near the end counts as being there.
    private static let reach: CGFloat = 40

    private func scroll(_ move: () -> Void) {
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.25), move)
    }

    /// Where the scroll view is, as far as following needs to know.
    private struct Place: Equatable {
        var contentHeight: CGFloat
        /// The height content shows in, above whatever covers the bottom.
        var viewport: CGFloat
        /// The offset that shows the end.
        var end: CGFloat
        /// How far the end of the content is below the viewport's end.
        var toEnd: CGFloat
    }
}

extension View {
    /// Opens the scroll view at its end and keeps it there as content grows,
    /// while `following` holds.
    func followsEnd(position: Binding<ScrollPosition>, following: Binding<Bool>) -> some View {
        modifier(FollowsEnd(position: position, following: following))
    }
}
