import SwiftUI

/// A scroll view that opens at its end and stays there while its content
/// grows, for as long as the reader is there. Scrolling away stops it, so
/// reading back is never pulled forward; reaching the end again, or setting
/// `following`, goes back to the end and resumes. The timeline and a task's
/// output both read this way.
///
/// The end is a real view, ``ScrollEnd``, placed last in the content. A
/// lazy stack only guesses the height of rows it has not laid out, so the
/// content's reported height is not where its rows end, and an offset
/// worked out from it lands short of the end or past it.
///
/// The reader leaves by scrolling: with a finger, or with a scroll the
/// system animates for them (the status bar's tap to the top). The page
/// settling as a bar below it resizes is animated too, and is not leaving.
///
/// Rows should span the scroll view and keep their margin inside: the
/// position holds on to a row by its frame, which lines up its leading
/// edge too.
private struct FollowsEnd<Shown: Equatable>: ViewModifier {
    @Binding var position: ScrollPosition
    @Binding var following: Bool
    /// What the content shows: when it changes, the content changed. The
    /// scroll view cannot say so itself, since a lazy stack's size also
    /// changes as scrolling lays out more rows.
    let shown: Shown

    /// Where the end mark's lower edge is in the scroll view; nil while
    /// the mark is too far away to be laid out.
    @State private var end: CGFloat?
    /// The lower edge of what shows, between the bars over the scroll view.
    @State private var floor: CGFloat = 0
    /// The page is as far back as it goes: its first row is at the top.
    /// Content that does not fill the page rests there, its end above the
    /// floor, and no scroll brings the end any lower.
    @State private var atStart = true
    @State private var phase: ScrollPhase = .idle
    /// An animated scroll to the end, made here, is under way.
    @State private var gliding = false
    /// The content or the bars changed and the page has not yet come to
    /// rest at its end. Only then is the mark away from the floor a reason
    /// to scroll: when neither changed, the reader moved the page (the
    /// system's scroll moves it before its phase says so).
    @State private var unsettled = false
    /// The animated scroll under way began with nothing to settle: it is
    /// not ours, and not the page finding its place around new content or
    /// a resized bar. The system scrolls for the reader.
    @State private var scrolledForReader = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var atEnd: Bool {
        end.map { $0 <= floor + ScrollEnd.reach } ?? false
    }

    private static func byFinger(_ phase: ScrollPhase) -> Bool {
        phase == .tracking || phase == .interacting || phase == .decelerating
    }


    func body(content: Content) -> some View {
        content
            .scrollPosition($position)
            .onPreferenceChange(ScrollEnd.Edge.self) { edge in
                end = edge
                if atEnd { gliding = false }
                settle(barsMoved: false)
            }
            .onChange(of: shown, initial: true) {
                unsettled = true
                // The mark is measured when the new content is laid out:
                // look once that has happened, in case it did not move.
                Task { @MainActor in settle(barsMoved: false) }
            }
            .onScrollGeometryChange(for: CGFloat.self) { geo in
                // The container is already what shows between the bars,
                // and the mark's edge is measured from its top.
                geo.containerSize.height.rounded()
            } action: { _, new in
                floor = new
                unsettled = true
                scrolledForReader = false
                settle(barsMoved: true)
            }
            .onScrollGeometryChange(for: Bool.self) { geo in
                geo.contentOffset.y <= 1 - geo.contentInsets.top
            } action: { _, new in
                atStart = new
                settle(barsMoved: false)
            }
            .onScrollPhaseChange { old, new in
                let leftByReader = Self.byFinger(old) || scrolledForReader
                phase = new
                scrolledForReader = new == .animating && !gliding && !unsettled
                if new != .animating { gliding = false }
                // Where the reader takes the page, and where they leave
                // it, is where they want to be.
                if Self.byFinger(new) || (new == .idle && leftByReader) {
                    following = atEnd
                }
                if new == .idle { settle(barsMoved: false) }
            }
            .onChange(of: following) { _, now in
                // Asked to follow again from somewhere back.
                guard now, !atEnd else { return }
                unsettled = true
                goToEnd(animated: true)
            }
    }

    /// Something moved: the end, the bars, or the reader.
    private func settle(barsMoved: Bool) {
        if Self.byFinger(phase) {
            following = atEnd
            return
        }
        // Not ours to correct: it is decided when the scroll stops.
        if scrolledForReader { return }
        guard following else {
            if atEnd { following = true }
            return
        }
        guard unsettled else { return }
        guard let end else {
            // The end is out of sight: opening, or a long way off.
            goToEnd(animated: false)
            return
        }
        // Below the floor there is more to show; above it a bar shrank or
        // rows turned out shorter than guessed, unless the page is at its
        // start: then the content is short and already rests where it
        // can. Glide only to new content.
        let short = end < floor && atStart
        if abs(end - floor) > 1, !short {
            goToEnd(animated: end > floor && !barsMoved)
        } else if phase == .idle {
            unsettled = false
        }
    }

    private func goToEnd(animated: Bool) {
        let glide = animated && !reduceMotion
        if glide { gliding = true }
        withAnimation(glide ? .easeOut(duration: 0.25) : nil) {
            position.scrollTo(id: ScrollEnd.id, anchor: .bottom)
        }
    }
}

/// The end of the content of a scroll view that follows its end:
/// the last view in its stack, as tall as the space wanted below the last
/// row.
struct ScrollEnd: View {
    static let id = "scroll-end"
    /// How near the end counts as being there.
    static let reach: CGFloat = 40

    var height: CGFloat = 1

    var body: some View {
        Color.clear
            .frame(height: max(height, 1))
            .accessibilityHidden(true)
            .background {
                GeometryReader { proxy in
                    Color.clear.preference(key: Edge.self, value: proxy.frame(in: .scrollView).maxY.rounded())
                }
            }
            .id(Self.id)
    }

    /// The mark's lower edge in its scroll view.
    struct Edge: PreferenceKey {
        static let defaultValue: CGFloat? = nil
        static func reduce(value: inout CGFloat?, nextValue: () -> CGFloat?) {
            value = nextValue() ?? value
        }
    }
}

extension View {
    /// Opens the scroll view at its end and keeps it there as `shown`
    /// changes, while `following` holds. The content ends in a
    /// ``ScrollEnd``.
    func followsEnd(position: Binding<ScrollPosition>, following: Binding<Bool>, shown: some Equatable) -> some View {
        modifier(FollowsEnd(position: position, following: following, shown: shown))
    }
}
