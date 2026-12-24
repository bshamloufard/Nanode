import SwiftUI

/// What a ``FollowingScroll`` knows of its page. Not the view's state: it
/// changes with every frame of a scroll, and nothing is drawn from it.
@MainActor
final class ScrollPage {
    struct Place {
        /// How far into the content the page's upper edge is.
        var top: CGFloat = 0
        /// The page's height: what shows between the bars.
        var floor: CGFloat = 0
        /// Where the rows that are laid out stand, the end among them, from
        /// the page's upper edge.
        var rows: [AnyHashable: CGRect] = [:]
        /// How far down the content ends: a guess while the end is not laid
        /// out.
        var end: CGFloat = 0

        /// How far the end is past the floor; less than nothing while there
        /// is room under it.
        var past: CGFloat { end - floor }
        var isAtEnd: Bool { past <= ScrollEnd.reach }
        /// All there is stands on the page, and leaves most of it empty.
        var isBare: Bool { top <= 0 && end < floor / 2 }

        func shows(_ row: some Hashable) -> Bool {
            rows[row].map { $0.maxY > 0 && $0.minY < floor } ?? false
        }

        /// Where `scrollTo` is to put a row for its lower edge to be at
        /// `edge`: the point of the page that is as far down it as the same
        /// point of the row.
        func point(for height: CGFloat, at edge: CGFloat) -> UnitPoint {
            let rest = floor - height
            return UnitPoint(x: 0.5, y: rest == 0 ? 1 : (edge - height) / rest)
        }
    }

    /// More than any content is tall.
    static let tallest: CGFloat = 1_000_000

    /// The content and the rows that are laid out, to be asked where they
    /// are.
    var content: GeometryProxy?
    var rows: [AnyHashable: GeometryProxy] = [:]
    private(set) var place = Place()
    /// Where the page last came to rest.
    var settled: Place?
    var phase: ScrollPhase = .idle
    /// Whether it followed when it last settled. `following` can have been
    /// set since: that is a request, and stands until it is seen to.
    var follows = true
    var settlesSoon = false
    /// A ``ScrollHold`` has it.
    var isHeld = false
    /// A row is being put where it belongs.
    var putting: Task<Void, Never>?

    /// Looks up where everything is. SwiftUI tells when something moves,
    /// but of each thing only twice a frame, and rows that land take more
    /// than that to find their places: what it told last may never have
    /// shown.
    func look() {
        guard let content else { return }
        let all = content.frame(in: .scrollView)
        let rows = rows.mapValues { $0.frame(in: .scrollView) }
        place = Place(
            top: -all.minY, floor: (content.bounds(of: .scrollView)?.height ?? 0).rounded(),
            rows: rows, end: rows[ScrollEnd.id]?.maxY ?? all.maxY)
    }

    /// Where its upper edge is on the screen.
    var screenTop: CGFloat {
        guard let content else { return 0 }
        return content.frame(in: .global).minY - content.frame(in: .scrollView).minY
    }

    /// A bar over the page has changed its height, and grew.
    private var barsMoved: Bool { place.floor != settled?.floor }
    var barsGrew: Bool { settled.map { place.floor < $0.floor } ?? true }

    /// Only what has changed since it settled is a reason to move the page:
    /// the bars, or where its content ends. When neither has, and it is not
    /// where it was, the reader moved it. So they did when it went up until
    /// its end was out of sight: it never does that by itself, and where
    /// the end is then is only a guess.
    var hasNews: Bool {
        guard let settled else { return true }
        if !place.shows(ScrollEnd.id), place.top < settled.top - 1 { return false }
        return barsMoved || abs((place.top + place.end) - (settled.top + settled.end)) > 1
    }
}

/// The end of the content of a ``FollowingScroll``: the last view in its
/// stack, as tall as the space wanted below the last row.
struct ScrollEnd: View {
    static let id = "scroll-end"
    /// How near the end counts as being there.
    static let reach: CGFloat = 40

    var height: CGFloat = 1

    var body: some View {
        Color.clear
            .frame(height: max(height, 1))
            .accessibilityHidden(true)
            .scrollRow(Self.id)
            .id(Self.id)
    }
}

extension View {
    /// A row of a ``FollowingScroll``, which knows where it stands while it
    /// is on the page.
    func scrollRow(_ id: some Hashable & Sendable) -> some View {
        modifier(ScrollRow(id: AnyHashable(id)))
    }
}

private struct ScrollRow: ViewModifier {
    let id: AnyHashable
    @Environment(\.scrollPage) private var page

    func body(content: Content) -> some View {
        content.background {
            GeometryReader { proxy in
                Color.clear
                    .onAppear { page?.rows[id] = proxy }
                    .onDisappear { page?.rows[id] = nil }
            }
        }
    }
}

extension EnvironmentValues {
    @Entry var scrollPage: ScrollPage?
}
