import SwiftUI

/// A scroll view that opens at its end and keeps to it while its content
/// grows, for as long as the reader is there. Scrolling away stops it, so
/// reading back is never pulled forward; reaching the end again, or setting
/// `following`, goes back to the end and resumes. The timeline, a step's
/// words and a task's output all read this way.
///
/// The page stands still for as long as there is room under the end, and
/// then glides on (``Stride``). It never goes back by itself: when its rows
/// grow shorter, the room under them grows.
///
/// Rows that load in above the others leave what is on the page where it
/// is. They wait for the page to be at rest, and land all at once. SwiftUI
/// keeps the place of a lazy stack by itself, but loses it when more than
/// fifteen or so land together, and does not let it be put right while the
/// page moves. On a page that is mostly empty they are what it opens with.
///
/// The content is a lazy stack of the rows it is given, each a
/// ``scrollRow(_:)``, and then a ``ScrollEnd``, the real end: a lazy stack
/// only guesses the height of rows it has not laid out. It is not a
/// `scrollTargetLayout()`: that has SwiftUI keep a row of its choice in
/// place, by moving the page all at once under rows that take their time.
struct FollowingScroll<Row, ID: Hashable & Sendable, Content: View>: View {
    /// How far the page goes when its end reaches the floor.
    enum Stride {
        /// As far as it must: output, which is watched go by.
        case line
        /// A third of a page further. What is read line by line should not
        /// move with every line.
        case page

        func room(on page: CGFloat) -> CGFloat {
            self == .page ? (page / 3).rounded() : 0
        }
    }

    @Binding var following: Bool
    let stride: Stride
    /// What it opens with rises into its place: it is the page, and not a
    /// part of one that moves by itself.
    let rises: Bool
    /// Keeps a row in its place while the ones above it open and close.
    let hold: ScrollHold?
    let rows: [Row]
    let id: KeyPath<Row, ID>
    /// `waits`: more rows have loaded above the ones it is given.
    let content: (_ rows: ArraySlice<Row>, _ waits: Bool) -> Content

    /// The first two rows that have landed. The ones above them wait. Two,
    /// because what loads above can take the first one in: a stretch of
    /// work has one row, however much of it there is.
    @State private var firsts: [ID] = []
    @State private var position = ScrollPosition()
    /// It stands at its end, and may be seen.
    @State private var isOpen = false
    /// The least the content measures: as far down as the page shows. A
    /// scroll view whose content grows shorter than that moves back to its
    /// new end.
    @State private var leastHeight: CGFloat = 0
    @State private var page = ScrollPage()
    @State private var glide = Glide()
    @State private var isGliding = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(
        following: Binding<Bool>, stride: Stride, rises: Bool = false, hold: ScrollHold? = nil, rows: [Row],
        id: KeyPath<Row, ID>,
        @ViewBuilder content: @escaping (_ rows: ArraySlice<Row>, _ waits: Bool) -> Content
    ) {
        _following = following
        self.stride = stride
        self.rises = rises
        self.hold = hold
        self.rows = rows
        self.id = id
        self.content = content
    }

    /// Where the rows that have landed begin.
    private var start: Int {
        for (place, first) in firsts.enumerated() {
            if let index = rows.firstIndex(where: { $0[keyPath: id] == first }) { return max(index - place, 0) }
        }
        return 0
    }

    var body: some View {
        let landed = rows[start...]
        let first = landed.first?[keyPath: id]
        ScrollViewReader { scroll in
            ScrollView {
                Landed(rows: landed, content: content)
                    .transaction(value: first) { $0.disablesAnimations = true }
                    .onGeometryChange(for: CGFloat.self, of: \.size.height) { _ in settleSoon(in: scroll) }
                    .frame(minHeight: leastHeight, alignment: .top)
                    .background {
                        GeometryReader { proxy in Color.clear.onAppear { page.content = proxy } }
                    }
                    .environment(\.scrollPage, page)
                    .animation(isOpen ? Motion.rise(reduced: reduceMotion) : nil) {
                        $0.modifier(
                            Lift(y: rises && !isOpen && !reduceMotion ? Motion.riseDistance : 0).ignoredByLayout())
                    }
            }
            .scrollPosition($position)
            .animation(isOpen ? Motion.reveal : nil) { $0.opacity(isOpen ? 1 : 0) }
            .onScrollGeometryChange(for: ScrollGeometry.self, of: \.self) { _, _ in settleSoon(in: scroll) }
            .onScrollPhaseChange { old, new in
                page.phase = new
                if new.isByFinger { stopGliding() }
                // Where the reader leaves the page is where they want it,
                // unless it is on its way: that ends the fling it was in.
                if new == .idle, old.isByFinger, !isGliding { rest() }
                land()
                settleSoon(in: scroll)
            }
            // What the reader opened as they asked the page to stay is laid
            // out with this frame.
            .onChange(of: following) { settleSoon(in: scroll) }
            .onChange(of: rows.prefix(2).map { $0[keyPath: id] }, initial: true) { land() }
            .onChange(of: isGliding) { land() }
            .onChange(of: first, initial: true) { old, _ in
                if !isOpen || old == nil || page.place.isBare { open(in: scroll) } else { hold(landed, in: scroll) }
            }
            .onAppear {
                hold?.attach(page) {
                    stopGliding()
                    leastHeight = ScrollPage.tallest
                } scroll: {
                    position.scrollTo(y: $0)
                } end: {
                    page.settled = page.place
                    leastHeight = page.place.top + page.place.floor
                    land()
                    settleSoon(in: scroll)
                }
            }
            .onDisappear { stopGliding() }
        }
    }

    private func land() {
        guard page.phase == .idle, !isGliding, !page.isHeld, page.putting == nil else { return }
        let now = rows.prefix(2).map { $0[keyPath: id] }
        if firsts != now { firsts = now }
    }

    /// Puts the page at its end before it is seen.
    private func open(in scroll: ScrollViewProxy) {
        isOpen = false
        put(ScrollEnd.id, height: 0, at: { page.place.floor }, in: scroll) {
            rest()
            isOpen = true
        }
    }

    /// Rows have come or gone above: what is on the page stays there. The
    /// lowest of it is put back where it was, the end if that is in sight:
    /// what is higher up may have changed with what came.
    private func hold(_ landed: ArraySlice<Row>, in scroll: ScrollViewProxy) {
        guard page.phase == .idle, !isGliding else { return }
        let before = page.place
        func keep(_ row: some Hashable & Sendable) {
            guard let frame = before.rows[row] else { return }
            put(row, height: frame.height, at: { frame.maxY }, in: scroll) {
                // What had settled is as much further down as the page is.
                page.settled?.top += page.place.top - before.top
            }
        }
        if before.shows(ScrollEnd.id) {
            keep(ScrollEnd.id)
        } else if let row = landed.last(where: { before.shows($0[keyPath: id]) }) {
            keep(row[keyPath: id])
        }
    }

    /// Puts the lower edge of a row where it belongs on the page. That takes
    /// a few frames: a lazy stack learns how tall its rows are by laying
    /// them out, and the bars come a frame after the page. It is there once
    /// it has stayed there.
    private func put(
        _ row: some Hashable & Sendable, height: CGFloat, at edge: @escaping () -> CGFloat,
        in scroll: ScrollViewProxy, then: @escaping () -> Void
    ) {
        // On its way the page can go as far down as it must, whatever the
        // stack takes the height of its rows for.
        leastHeight = ScrollPage.tallest
        scroll.scrollTo(row, anchor: page.place.point(for: height, at: edge()))
        page.putting?.cancel()
        page.putting = Task {
            var wasThere = false
            for _ in 0..<8 {
                if Task.isCancelled || isGliding || page.phase.isByFinger { break }
                page.look()
                let frame = page.place.rows[row]
                // Or as near as it gets: the content begins on the page.
                let isThere =
                    frame.map { abs($0.maxY - edge()) <= 1 || $0.maxY < edge() && page.place.top <= 0 } ?? false
                if isThere, wasThere { break }
                if !isThere {
                    scroll.scrollTo(row, anchor: page.place.point(for: frame?.height ?? height, at: edge()))
                }
                wasThere = isThere
                try? await Task.sleep(for: .milliseconds(16))
            }
            guard !Task.isCancelled else { return }
            page.putting = nil
            page.look()
            leastHeight = page.place.top + page.place.floor
            then()
            land()
            settle(in: scroll)
        }
    }

    /// Something moved, the end, the bars or the page, or was asked to.
    /// Where everything is is looked up once the frame is done.
    private func settleSoon(in scroll: ScrollViewProxy) {
        guard !page.settlesSoon else { return }
        page.settlesSoon = true
        Task { @MainActor in
            page.settlesSoon = false
            settle(in: scroll)
        }
    }

    private func settle(in scroll: ScrollViewProxy) {
        // What puts the page somewhere, or takes it there, looks for itself.
        guard isOpen, page.putting == nil, !isGliding, !page.isHeld else { return }
        page.look()
        if following, !page.follows {
            // Asked to follow again, from somewhere back. From far back,
            // the last page of the way is enough to see.
            page.follows = true
            let way = min(page.place.past, page.place.floor)
            if !page.place.isAtEnd { return goOn(from: page.place.top + page.place.past - way, room: 0, in: scroll) }
        }
        // The finger moves the page, or it stays where the reader left it,
        // or they had the system move it: a tap on the status bar is no
        // phase of the scroll.
        guard following, !page.phase.isByFinger, page.hasNews else {
            page.follows = page.place.isAtEnd
            // Told to stay, with its end still there: what has grown so far
            // is what the reader opened.
            if page.follows, !following { rest() }
            following = page.follows
            return
        }
        let place = page.place
        if place.past <= 0.5 {
            rest()
        } else if page.barsGrew || place.past > 2 * place.floor {
            // A bar takes the page along as it grows over it. And what lands
            // by the page (a thread that was away) is not watched.
            scroll.scrollTo(ScrollEnd.id, anchor: .bottom)
        } else {
            goOn(from: place.top, room: stride.room(on: place.floor), in: scroll)
        }
    }

    /// The page is where it should be, and stays there whatever its rows do.
    private func rest() {
        guard page.phase == .idle else { return }
        page.look()
        page.settled = page.place
        leastHeight = page.place.top + page.place.floor
    }

    private func goOn(from start: CGFloat, room: CGFloat, in scroll: ScrollViewProxy) {
        isGliding = true
        glide.start(page: page, from: start, room: room, atOnce: reduceMotion) { top, goal in
            leastHeight = goal + page.place.floor
            position.scrollTo(y: top)
        } arrived: {
            isGliding = false
            if page.place.isAtEnd { rest() } else { scroll.scrollTo(ScrollEnd.id, anchor: .bottom) }
        }
    }

    private func stopGliding() {
        glide.stop()
        isGliding = false
    }
}

/// The rows on the page and around it. A view of its own: nothing in it
/// changes while the page is on its way.
private struct Landed<Row, Content: View>: View {
    let rows: ArraySlice<Row>
    let content: (_ rows: ArraySlice<Row>, _ waits: Bool) -> Content

    var body: some View { content(rows, rows.startIndex > 0) }
}

/// Draws the content off its place.
private struct Lift: GeometryEffect {
    var y: CGFloat

    var animatableData: CGFloat {
        get { y }
        set { y = newValue }
    }

    func effectValue(size: CGSize) -> ProjectionTransform {
        ProjectionTransform(CGAffineTransform(translationX: 0, y: y))
    }
}

extension ScrollPhase {
    var isByFinger: Bool { self == .tracking || self == .interacting || self == .decelerating }
}
