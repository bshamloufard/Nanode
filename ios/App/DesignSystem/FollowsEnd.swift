import SwiftUI

/// A scroll view that opens at its end and stays there while its content
/// grows, for as long as the reader is there. Scrolling away stops it, so
/// reading back is never pulled forward; reaching the end again, or setting
/// `following`, goes back to the end and resumes. The timeline and a task's
/// output both read this way.
///
/// Only a finger stops it. A scroll the system makes (the status bar's tap
/// to the top) cannot be told from the ones made here or from the page
/// settling when a bar below it resizes: all report the same phase.
///
/// Rows should span the scroll view and keep their margin inside: the
/// position holds on to a row by its frame, which lines up its leading
/// edge too.
private struct FollowsEnd: ViewModifier {
    @Binding var position: ScrollPosition
    @Binding var following: Bool

    @State private var atEnd = true
    @State private var opened = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .scrollPosition($position)
            .onScrollGeometryChange(for: Bool.self) { geo in
                geo.contentOffset.y + geo.containerSize.height - geo.contentInsets.bottom
                    >= geo.contentSize.height - 40
            } action: { _, isAtEnd in
                atEnd = isAtEnd
                if isAtEnd { following = true }
            }
            .onScrollPhaseChange { old, phase in
                // Where a finger leaves the page is where the reader wants
                // to be; our own scrolls never stop the following.
                let byFinger: [ScrollPhase] = [.tracking, .interacting, .decelerating]
                if byFinger.contains(phase) || (byFinger.contains(old) && phase == .idle) {
                    following = atEnd
                }
            }
            .onScrollGeometryChange(for: End.self) { geo in
                End(
                    contentHeight: geo.contentSize.height,
                    y: max(-geo.contentInsets.top,
                           geo.contentSize.height - geo.containerSize.height + geo.contentInsets.bottom)
                )
            } action: { old, new in
                if !opened, new.contentHeight > 0 {
                    // Open at the end, at the exact offset: content shorter
                    // than the screen stays at the top. (defaultScrollAnchor(
                    // .bottom, for: .initialOffset) misplaces it.)
                    opened = true
                    position.scrollTo(y: new.y)
                    return
                }
                guard following else { return }
                if new.y > old.y {
                    // More to show, or less room to show it in.
                    scroll { position.scrollTo(y: new.y) }
                } else if new.contentHeight < old.contentHeight {
                    // A lazy stack guesses the height of a row it has not
                    // laid out, and the guess can be far too tall. The
                    // scroll that followed the guess is aimed past the real
                    // end, and left alone it comes to rest at the top.
                    position.scrollTo(y: new.y)
                }
            }
            .onChange(of: following) { _, now in
                // Asked to follow again from somewhere back: go to the end.
                guard now, !atEnd else { return }
                scroll { position.scrollTo(edge: .bottom) }
            }
    }

    private func scroll(_ move: () -> Void) {
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.25), move)
    }

    /// The offset that shows the end of the content.
    private struct End: Equatable {
        var contentHeight: CGFloat
        var y: CGFloat
    }
}

extension View {
    /// Opens the scroll view at its end and keeps it there as content grows,
    /// while `following` holds.
    func followsEnd(position: Binding<ScrollPosition>, following: Binding<Bool>) -> some View {
        modifier(FollowsEnd(position: position, following: following))
    }
}
